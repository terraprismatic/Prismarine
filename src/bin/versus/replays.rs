//! One portable recording per completed stock v1.10c match. Only the launcher
//! reads replay files; TH19 receives picks, seeds and bounded input masks.
use super::{Outcome, Pick, Result, directory, import};
use bincode::Options;
use prismarine_netplay::{
    lobby::valid_name,
    trial::{read, send},
};
use prismarine_th19::bridge::{
    LobbyReply, MOVEMENT, ROUND_LIMIT, ReplaySummary, Request, Score, VICTORY_TICKS, WorldCheck,
    valid_replay_counters,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};

#[cfg(test)]
#[path = "replay_tests.rs"]
mod tests;

const MAGIC: &[u8; 8] = b"PMR19\0\x01\0";
const MAX_FILE: u64 = 320 * 1024;
// A UTF-8 opponent can use up to 96 bytes. Keep the complete list under
// DIRECTORY_LIMIT, including bincode lengths, date and both picks.
const MAX_ROWS: usize = 320;

#[derive(Serialize, Deserialize)]
pub(super) struct Tape {
    pub session: u64,
    pub ordinal: u32,
    pub recorded_ms: u64,
    pub opponent: String,
    pub picks: [Pick; 2],
    pub prior_ids: Option<[u32; 2]>,
    pub rounds: Vec<Round>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Round {
    pub seed: [u32; 4],
    pub initial: [u8; 32],
    pub inputs: Vec<[u8; 2]>,
    pub checks: Vec<[u8; 32]>,
    pub winner: u8,
    pub victory: Vec<u8>,
}

fn date(ms: u64) -> Result<String> {
    use windows_sys::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
    };
    let ticks = ms
        .checked_mul(10_000)
        .and_then(|t| t.checked_add(116_444_736_000_000_000))
        .ok_or("Invalid replay date")?;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: Both output records live through each call. A null timezone
    // selects the viewer's Windows timezone including daylight saving.
    unsafe {
        if FileTimeToSystemTime(&file, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
            || local.wYear > 9999
        {
            return Err("Invalid replay date".into());
        }
    }
    Ok(format!(
        "{:02}/{:02}/{:04}",
        local.wDay, local.wMonth, local.wYear
    ))
}

impl Tape {
    pub(super) fn validate(&self) -> Result<()> {
        if self.ordinal == 0
            || !valid_name(&self.opponent)
            || !self.picks.into_iter().all(Pick::valid)
            || !(2..=3).contains(&self.rounds.len())
            || self
                .prior_ids
                .is_some_and(|ids| self.ordinal == 1 || !valid_replay_counters(ids))
        {
            return Err("Invalid replay setup".into());
        }
        let mut score = Score::default();
        for r in &self.rounds {
            if ![r.seed[0], r.seed[2]]
                .iter()
                .all(|s| (1..0x7fff_ffff).contains(s))
                || r.inputs.is_empty()
                || r.inputs.len() >= ROUND_LIMIT
                || r.checks.len() != r.inputs.len().div_ceil(60)
                || r.victory.len() != VICTORY_TICKS as usize
                || r.victory.iter().any(|m| m & !MOVEMENT != 0)
            {
                return Err("Invalid replay round".into());
            }
            score.award(r.winner)?;
        }
        if !score.complete() {
            return Err("Incomplete replay".into());
        }
        Ok(())
    }

    fn summary(&self, id: u64) -> Result<ReplaySummary> {
        let frames: usize = self.rounds.iter().map(|r| r.inputs.len()).sum();
        Ok(ReplaySummary {
            id,
            opponent: self.opponent.clone(),
            picks: self.picks,
            rounds: self.rounds.len() as u8,
            seconds: (frames / 60) as u32,
            date: date(self.recorded_ms)?,
        })
    }

    fn save(&self, dir: &Path) -> Result<bool> {
        self.validate()?;
        date(self.recorded_ms)?;
        if self.ordinal > 1 && self.prior_ids.is_none() {
            return Err("Import the original session ZIP, not a split rematch".into());
        }
        fs::create_dir_all(dir)?;
        let target = dir.join(format!("{:016x}-{:03}.pmr", self.session, self.ordinal));
        if target.try_exists()? {
            return Ok(false);
        }
        let data = bincode::DefaultOptions::new()
            .with_limit(MAX_FILE - 40)
            .serialize(self)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(MAGIC)?;
        tmp.write_all(&Sha256::digest(&data))?;
        tmp.write_all(&data)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(target)?;
        Ok(true)
    }

    fn load(path: &Path) -> Result<(Self, u64)> {
        let mut data = Vec::new();
        fs::File::open(path)?
            .take(MAX_FILE + 1)
            .read_to_end(&mut data)?;
        if !(40..=MAX_FILE as usize).contains(&data.len())
            || !data.starts_with(MAGIC)
            || Sha256::digest(&data[40..])[..] != data[8..40]
        {
            return Err("Unsupported or damaged replay".into());
        }
        let id = u64::from_le_bytes(data[8..16].try_into()?);
        let tape: Self = bincode::DefaultOptions::new()
            .with_limit(MAX_FILE)
            .reject_trailing_bytes()
            .deserialize(&data[40..])?;
        tape.validate()?;
        if tape.ordinal > 1 && tape.prior_ids.is_none() {
            return Err("Missing replay rematch state".into());
        }
        Ok((tape, id))
    }
}

pub(super) fn import_zip(path: &Path) -> Result<usize> {
    let dir = directory()?.join("replays");
    let modified = fs::metadata(path)?
        .modified()?
        .duration_since(UNIX_EPOCH)?
        .as_millis() as u64;
    let mut saved = 0;
    for mut tape in import::archive(path)? {
        if tape.recorded_ms == 0 {
            tape.recorded_ms = modified;
        }
        saved += usize::from(tape.save(&dir)?);
    }
    Ok(saved)
}

#[derive(Default)]
pub(super) struct Library(Vec<(u64, PathBuf)>);

impl Library {
    fn scan(&mut self, dir: &Path) -> Result<Vec<ReplaySummary>> {
        self.0.clear();
        if !dir.try_exists()? {
            return Ok(Vec::new());
        }
        let mut rows = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type()?.is_file()
                || !path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("pmr"))
            {
                continue;
            }
            let Ok((tape, id)) = Tape::load(&path) else {
                continue;
            };
            let Ok(row) = tape.summary(id) else { continue };
            rows.push(((tape.recorded_ms, tape.ordinal, id), row, path));
        }
        rows.sort_unstable_by_key(|r| std::cmp::Reverse(r.0));
        rows.dedup_by_key(|r| r.1.id);
        rows.truncate(MAX_ROWS);
        Ok(rows
            .into_iter()
            .map(|(_, row, path)| {
                self.0.push((row.id, path));
                row
            })
            .collect())
    }

    pub(super) fn list(&mut self) -> LobbyReply {
        match directory().and_then(|root| self.scan(&root.join("replays"))) {
            Ok(rows) => LobbyReply::Replays(rows),
            Err(_) => LobbyReply::Failed,
        }
    }

    pub(super) async fn refresh(&mut self) -> LobbyReply {
        // Keep directory reads off the runtime. Never hold TH19 past its
        // 20-second IPC timeout, even on a slow or disconnected drive.
        self.0.clear();
        let scan = tokio::task::spawn_blocking(|| {
            let mut library = Self::default();
            let reply = library.list();
            (library, reply)
        });
        match timeout(Duration::from_secs(5), scan).await {
            Ok(Ok((library, reply))) => {
                *self = library;
                reply
            }
            _ => LobbyReply::Failed,
        }
    }

    async fn open(&self, id: u64) -> Result<Playback> {
        let (_, path) = self
            .0
            .iter()
            .find(|(key, _)| *key == id)
            .ok_or("Replay not listed")?;
        let (tape, current) = Tape::load(path)?;
        if current != id {
            return Err("Replay changed. Refresh the list.".into());
        }
        Ok(Playback {
            tape,
            listener: TcpListener::bind("127.0.0.1:0").await?,
            token: rand::random(),
        })
    }

    pub(super) async fn watch(&self, stream: &mut TcpStream, id: u64) -> Result<Option<Playback>> {
        let Ok(playback) = self.open(id).await else {
            send(stream, &LobbyReply::Failed).await?;
            return Ok(None);
        };
        send(
            stream,
            &LobbyReply::Playback {
                port: playback.listener.local_addr()?.port(),
                token: playback.token,
                picks: playback.tape.picks,
            },
        )
        .await?;
        Ok(Some(playback))
    }
}

pub(super) struct Playback {
    listener: TcpListener,
    token: u128,
    tape: Tape,
}

impl Playback {
    pub(super) async fn run(self, status: impl Fn(String)) -> Result<Outcome> {
        let (mut stream, addr) = timeout(Duration::from_secs(90), self.listener.accept()).await??;
        stream.set_nodelay(true)?;
        if !addr.ip().is_loopback() || read::<(u32, u128)>(&mut stream).await? != (3, self.token) {
            return Err("Wrong local replay client".into());
        }
        send(&mut stream, &(3u32, self.token)).await?;
        let tape = self.tape;
        if !matches!(read::<Request>(&mut stream).await?, Request::Selected(picks) if picks == tape.picks)
        {
            return Err("Recorded character or card selection failed".into());
        }
        send(&mut stream, &tape.picks).await?;
        send(&mut stream, &tape.prior_ids).await?;
        let mut outcome = Outcome::default();
        for (index, round) in tape.rounds.iter().enumerate() {
            status(format!(
                "Replay vs {}   Round {}/{}",
                tape.opponent,
                index + 1,
                tape.rounds.len()
            ));
            round
                .play(&mut stream)
                .await
                .map_err(|e| format!("Replay stopped in round {}: {e}", index + 1))?;
            outcome.compared += round.inputs.len();
        }
        Ok(outcome)
    }
}

impl Round {
    async fn play(&self, stream: &mut TcpStream) -> Result<()> {
        if !matches!(read::<Request>(stream).await?, Request::Seed(_)) {
            return Err("Missing replay seed request".into());
        }
        send(stream, &self.seed).await?;
        if !matches!(read::<Request>(stream).await?, Request::Ready(check) if check.digest == self.initial)
        {
            return Err("Initial state differs from the recording".into());
        }
        send(stream, &self.initial).await?;
        let mut verified = 0;
        let mut hash = Sha256::new();
        // The native loop asks for the next pair before observing the prior
        // world's KO. The one neutral lookahead is never applied on a valid tape.
        for frame in 0..=self.inputs.len() {
            let Request::Frame {
                frame: n,
                input: 0,
                hashes,
            } = read(stream).await?
            else {
                return Err(format!("Unexpected replay end at update {frame}").into());
            };
            if n != frame || hashes.len() != usize::from(frame >= 2) {
                return Err("Replay frame out of order".into());
            }
            for check in hashes {
                self.verify(&mut verified, &mut hash, check)?;
            }
            send(stream, self.inputs.get(frame).unwrap_or(&[0; 2])).await?;
        }
        let Request::End {
            winner: Some(winner),
            hashes,
        } = read(stream).await?
        else {
            return Err("Missing recorded round result".into());
        };
        for check in hashes {
            self.verify(&mut verified, &mut hash, check)?;
        }
        if winner != self.winner || verified != self.inputs.len() {
            return Err("Replay outcome differs".into());
        }
        send(stream, &verified).await?;
        for (tick, mask) in self.victory.iter().enumerate() {
            if !matches!(read::<Request>(stream).await?, Request::Victory(n, 0) if n as usize == tick)
            {
                return Err("Invalid replay victory tick".into());
            }
            send(stream, mask).await?;
        }
        Ok(())
    }

    fn verify(&self, verified: &mut usize, hash: &mut Sha256, check: WorldCheck) -> Result<()> {
        if self.inputs.get(*verified).map(|input| input.map(u32::from)) != Some(check.inputs) {
            return Err(format!("Replay input differs at update {}", *verified + 1).into());
        }
        hash.update(check.digest);
        *verified += 1;
        if (verified.is_multiple_of(60) || *verified == self.inputs.len())
            && hash.finalize_reset()[..] != self.checks[(*verified - 1) / 60]
        {
            return Err(format!(
                "Replay state differs at updates {}–{}",
                (*verified - 1) / 60 * 60 + 1,
                verified
            )
            .into());
        }
        Ok(())
    }
}
