    use prismarine_netplay::{
    compatibility::{Manifest, identify},
    game_process::running_games,
    installation::{Installation, Profile},
    pairing::{self, Progress},
    rooms::Role,
    trial::{Outcome, Result, Trial, local_rooms},
};
use prismarine_th19::bridge::Pick;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use tokio::{sync::oneshot, time::sleep};

mod display;
mod import;
mod lobby;
mod memory;
mod recovery;
mod replays;
mod ui;

const LOADER: &str = "d374d4b9fee99052d74b2f1899bb9dff540e891f205b9434dbb4a04320a39a3c";
const MODULE: &str = "modules/th19_prismarine.dll";
const MARKER: &str = "modules/prismarine-lab.txt";
const HOST: &str = "modules/prismarine-lab.jsonl";
const GUEST: &str = "modules/prismarine-guest.jsonl";
const PROXY: &str = "d3d9.dll";
const GAME: &str = "th19.exe";

fn steam_folder() -> PathBuf {
    env::var_os("PRISMARINE_STEAM")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap_or_default()).join("Steam")
        })
}

fn directory() -> Result<PathBuf> {
    Ok(env::current_exe()?
        .parent()
        .ok_or("Missing trial directory")?
        .to_owned())
}

fn game_folder() -> PathBuf {
    if let Some(path) = env::var_os("PRISMARINE_TH19") {
        return path.into();
    }
    if let Ok(dir) = directory()
        && let Ok(path) = fs::read_to_string(dir.join("game-folder.txt"))
        && Path::new(path.trim()).join(GAME).is_file()
    {
        return path.trim().into();
    }
    steam_folder().join("steamapps/common/th19")
}

struct Setup {
    steam: Option<PathBuf>,
    game: PathBuf,
    loader: Vec<u8>,
    adapter: Vec<u8>,
    manifest: Manifest,
    display: display::Display,
}
impl Setup {
    fn read(path: &Path, local: bool, menu: Option<&Session>) -> Result<Self> {
        let dir = directory()?;
        let steam = steam_folder();
        if !path.join(GAME).is_file() {
            return Err("Choose the folder containing th19.exe.".into());
        }
        let game = path.canonicalize()?;
        let pids = running_games()?;
        if !pids.is_empty() {
            return Err(format!("Close TH19 first. Still running: th19.exe {pids:?}. Check Task Manager if the window is gone.").into());
        }
        let loader = fs::read(dir.join("th19loader.dll"))
            .map_err(|_| "Extract the complete trial zip including th19loader.dll")?;
        if hex::encode(Sha256::digest(&loader)) != LOADER {
            return Err("Unexpected th19loader build".into());
        }
        let adapter = fs::read(dir.join("th19_prismarine.dll"))
            .map_err(|_| "Missing th19_prismarine.dll in the trial directory")?;
        if let Some(session) = menu
            && let Some(backup) = recovery::retry(&game, &session.folder, &loader, &adapter)?
        {
            session.status(format!("Recovered interrupted TH19 menu. Backup: {}", backup.display()));
        }
        if game.join(PROXY).try_exists()? || game.join("modules").try_exists()? {
            return Err("Existing d3d9.dll or modules folder found. Use a clean install. See the trial guide for recovery.".into());
        }
        println!("Checking TH19 v1.10c and game data...");
        let manifest = Installation::scan(&game, Profile::Stock)?.manifest;
        let steam = match identify(manifest.executable)
            .filter(|b| b.version == "v1.10c")
            .map(|b| b.edition)
        {
            Some("Standalone" | "Large Address Aware") => {
                prismarine_th19::layout::verify_image(&fs::read(game.join(GAME))?)?;
                None
            }
            Some("Steam") if steam.join("steam.exe").is_file() => Some(steam),
            Some("Steam") => {
                return Err("Set PRISMARINE_STEAM to the directory containing steam.exe".into());
            }
            _ => return Err("Use standalone, standalone 4 GB or Steam v1.10c.".into()),
        };
        let display = display::Display::read(local)?;
        Ok(Self {
            steam,
            game,
            loader,
            adapter,
            manifest,
            display,
        })
    }
    fn digest(&self) -> [u8; 32] {
        Sha256::digest(&self.adapter).into()
    }

    async fn launch(
        &self,
        marker: &str,
        same_folder_guest: Option<&Trial>,
        paired_guest: bool,
        started: &mut bool,
    ) -> Result<()> {
        if !paired_guest && !running_games()?.is_empty() {
            return Err("Close TH19 before the trial".into());
        }
        if display::Display::read(false)? != self.display {
            return Err("TH19 display settings changed. Restart the trial.".into());
        }
        fs::create_dir(self.game.join("modules")).map_err(|e| format!(
            "Could not stage Prismarine in the game folder. Check write access and existing mods. {e}"
        ))?;
        let mut staging = Staging {
            setup: self,
            owned: vec![],
            started: false,
        };
        staging.create(MODULE, &self.adapter)?;
        staging.create(MARKER, marker.as_bytes())?;
        staging.create(PROXY, &self.loader)?;
        if let Some(steam) = &self.steam {
            Command::new(steam.join("steam.exe"))
                .args(["-applaunch", "2400340"])
                .spawn()?;
        } else {
            Command::new(self.game.join(GAME))
                .current_dir(&self.game)
                .spawn()?;
        }
        staging.started = true;
        *started = true;
        let first_log = if marker.starts_with("title-test") || marker.starts_with("offline-host") || marker.starts_with("title-lobby\n") {
            HOST
        } else {
            GUEST
        };
        self.wait_for_load(first_log).await?;
        if let Some(guest) = same_folder_guest {
            fs::write(self.game.join(MARKER), guest.marker()?)?;
            let mut second = Command::new(self.game.join(GAME));
            if self.steam.is_some() {
                second
                    .env("SteamAppId", "2400340")
                    .env("SteamGameId", "2400340");
            }
            second.current_dir(&self.game).spawn()?;
            self.wait_for_load(GUEST).await?;
        }
        Ok(())
    }

    async fn wait_for_load(&self, name: &str) -> Result<()> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(35) {
            if let Ok(text) = fs::read_to_string(self.game.join(name))
                && let Some(line) = text.lines().next()
                && let Ok(row) = serde_json::from_str::<serde_json::Value>(line)
            {
                if row["event"] == "offline_lab_loaded"
                    && running_games()?.iter().any(|pid| row["pid"] == *pid)
                {
                    return Ok(());
                }
                return Err(format!("Unexpected game startup record {row}").into());
            }
            sleep(Duration::from_millis(100)).await;
        }
        Err("TH19 did not start the verified adapter in time".into())
    }

    async fn archive(&self, logs: &Path, setup: &LogSetup, failure: Option<&str>) -> Result<()> {
        self.collect(logs, Some(setup), failure, "host", None).await
    }

    async fn collect(&self, logs: &Path, setup: Option<&LogSetup>, failure: Option<&str>, first_role: &str, menu_marker: Option<&str>) -> Result<()> {
        let start = Instant::now();
        loop {
            let pids = running_games()?;
            if pids.is_empty() {
                break;
            }
            if start.elapsed() > Duration::from_secs(30) {
                if setup.is_none()
                    && let Some(marker) = menu_marker
                    && recovery::remember(&self.game, logs, &self.loader, &self.adapter, marker)
                {
                    return Err(format!("TH19 is still running (PID {pids:?}). Close it, then retry Play in TH19 from this launcher to back up the menu files.").into());
                }
                return Err(
                    "TH19 is still running. Close it and follow the cleanup steps in the guide."
                        .into(),
                );
            }
            sleep(Duration::from_millis(150)).await;
        }
        if self
            .game
            .join("modules")
            .symlink_metadata()?
            .file_type()
            .is_symlink()
            || fs::read(self.game.join(PROXY))? != self.loader
            || fs::read(self.game.join(MODULE))? != self.adapter
        {
            return Err("Files changed during the test. Check the game directory manually.".into());
        }
        for (name, role) in [(HOST, first_role), (GUEST, "guest")] {
            let source = self.game.join(name);
            if source.try_exists()? {
                let Some(setup) = setup else {
                    // A cancelled title menu has no match ID or gameplay tape.
                    let attempt = logs.join(format!("attempt-{:016x}-menu.jsonl", rand::random::<u64>()));
                    fs::copy(&source, attempt)?;
                    fs::remove_file(source)?;
                    continue;
                };
                let match_id = setup.id;
                let path = match_log(logs, match_id, role);
                let mut out = gzip(&path)?;
                let mut replay = gzip(&input_log(logs, match_id, role))?;
                let full = env::var_os("PRISMARINE_FULL_LOG").is_some();
                // Keep the ID even if somebody renames the download. The
                // launcher can diagnose failures invisible to the adapter.
                let header = serde_json::json!({
                    "event":"trial_log", "match_id":format!("{match_id:016x}"),
                    "role":role, "launcher_error":failure, "host_ping_us":setup.host_ping_us,
                    "compact":!full,"auto_delay":setup.auto, "delay":setup.delay
                });
                writeln!(out, "{header}")?;
                writeln!(replay, "{header}")?;
                pack_log(&source, &mut out, &mut replay, full)?;
                out.finish()?.sync_all()?;
                replay.finish()?.sync_all()?;
                fs::remove_file(source)?;
            }
        }
        for name in [PROXY, MODULE, MARKER] {
            fs::remove_file(self.game.join(name))?;
        }
        fs::remove_dir(self.game.join("modules"))?;
        Ok(())
    }
}

fn match_log(folder: &Path, id: u64, role: &str) -> PathBuf {
    folder.join(format!("{id:016x}-match-{role}.jsonl.gz"))
}

fn input_log(folder: &Path, id: u64, role: &str) -> PathBuf {
    folder.join(format!("{id:016x}-inputs-{role}.jsonl.gz"))
}

fn bundle_logs(folder: &Path, id: u64, role: &str, session: PathBuf) -> Result<PathBuf> {
    let destination = folder.join(format!("{id:016x}-logs-{role}.zip"));
    let mut files = vec![session];
    for side in ["host", "guest"] {
        for path in [match_log(folder, id, side), input_log(folder, id, side)] {
            if path.try_exists()? {
                files.push(path);
            }
        }
    }
    let mut staged = tempfile::NamedTempFile::new_in(folder)?;
    let mut archive = zip::ZipWriter::new(staged.as_file_mut());
    for path in &files {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("Invalid log filename")?;
        // The diagnostics and inputs are already compressed.
        archive.start_file(name, zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored))?;
        std::io::copy(&mut fs::File::open(path)?, &mut archive)?;
    }
    archive.finish()?.sync_all()?;
    staged.persist_noclobber(&destination)?;
    for path in files {
        if let Err(error) = fs::remove_file(&path) {
            eprintln!(
                "Could not remove the archived copy at {}. {error}",
                path.display()
            );
        }
    }
    Ok(destination)
}

fn gzip(path: &Path) -> Result<flate2::write::GzEncoder<fs::File>> {
    Ok(flate2::write::GzEncoder::new(
        fs::File::create_new(path)?,
        flate2::Compression::default(),
    ))
}

#[cfg(test)]
#[test]
fn bundle_preserves_logs_when_destination_exists() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let id = 1;
    let session = folder.path().join("0000000000000001-session.txt");
    let log = match_log(folder.path(), id, "host");
    let destination = folder.path().join("0000000000000001-logs-host.zip");
    fs::write(&session, b"setup")?;
    fs::write(&log, b"diagnostics")?;
    fs::write(&destination, b"previous archive")?;

    assert!(bundle_logs(folder.path(), id, "host", session.clone()).is_err());
    assert_eq!(fs::read(session)?, b"setup");
    assert_eq!(fs::read(log)?, b"diagnostics");
    assert_eq!(fs::read(destination)?, b"previous archive");
    Ok(())
}

// Run only after the game exits. Fingerprint the complete confirmed world
// before removing the high-entropy component hashes from the archive.
fn pack_log(
    source: &Path,
    out: &mut impl Write,
    replay: &mut impl Write,
    full: bool,
) -> Result<()> {
    use serde_json::{Value, json};
    for line in BufReader::new(fs::File::open(source)?).lines() {
        let line = line?;
        let Ok(mut row) = serde_json::from_str::<Value>(&line) else {
            writeln!(out, "{line}")?;
            continue;
        };
        let event = row["event"].as_str().unwrap_or_default().to_owned();
        if full {
            writeln!(out, "{line}")?;
        }
        if matches!(
            event.as_str(),
            "network_start" | "match_begin" | "match_complete" | "replay_end" | "desync" | "victory_input"
        ) {
            writeln!(replay, "{row}")?;
        }
        if let Some(worlds) = row.get_mut("worlds").and_then(Value::as_array_mut) {
            for w in worlds {
                writeln!(replay, "{}", w["inputs"])?;
                if !full {
                    // Keep the original replay hash comparable to pre-v10 recordings.
                    // Live peers always compare the entire world, including ECL.
                    let ecl = w.as_object_mut().and_then(|obj| obj.remove("ecl"));
                    let digest = Sha256::digest(serde_json::to_vec(w)?);
                    let mut compact = json!({"frame":w["frame"],"inputs":w["inputs"],"hash":hex::encode(&digest[..16]),
                        "players": [ &w["players"][0].as_array().ok_or("missing P1")?[..4],
                                    &w["players"][1].as_array().ok_or("missing P2")?[..4]]});
                    if let Some(ecl) = ecl {
                        compact["ecl"] = ecl
                            .as_str()
                            .and_then(|s| s.get(..32))
                            .ok_or("invalid enemy script digest")?
                            .into();
                    }
                    if matches!(event.as_str(), "confirmed_knockout" | "confirmed_timeout") {
                        compact["combat"] = w["combat"].take();
                    }
                    if w.get("timeout").is_some() {
                        compact["timeout"] = w["timeout"].take();
                        compact["native_frame"] = w["native_frame"].take();
                    }
                    *w = compact;
                }
            }
        }
        if matches!(event.as_str(), "confirmed_knockout" | "confirmed_timeout") {
            writeln!(
                replay,
                "{}",
                json!({"event":event,"winner":row["winner"],"score":row["score"]})
            )?;
        }
        if !full {
            if event == "network_tick"
                && let Some(obj) = row.as_object_mut()
            {
                obj.retain(|k, _| {
                    matches!(
                        k.as_str(),
                        "event"
                            | "index"
                            | "submitted"
                            | "depths"
                            | "worlds"
                            | "total_us"
                            | "checkpoint_us"
                            | "previous_forward_us"
                            | "interval_us"
                    )
                });
            }
            writeln!(out, "{row}")?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires a directory of archived trial logs"]
fn compress_archived_matches() -> Result<()> {
    let dir = PathBuf::from(env::var("PRISMARINE_LOG_SOURCE")?);
    let output = PathBuf::from(env::var("PRISMARINE_LOG_OUTPUT")?);
    fs::create_dir_all(&output)?;
    for entry in fs::read_dir(dir)? {
        let source = entry?.path();
        let name = source.file_stem().unwrap().to_string_lossy();
        if !name.ends_with("-host") && !name.ends_with("-guest") {
            continue;
        }
        let mut log = gzip(&output.join(format!("{name}.jsonl.gz")))?;
        let mut replay = gzip(&output.join(format!("{name}.inputs.jsonl.gz")))?;
        pack_log(&source, &mut log, &mut replay, false)?;
        println!(
            "{name} original {} compact {} replay {}",
            source.metadata()?.len(),
            log.finish()?.metadata()?.len(),
            replay.finish()?.metadata()?.len()
        );
    }
    Ok(())
}

fn game_failure(path: &Path) -> Option<String> {
    let file = flate2::read::GzDecoder::new(fs::File::open(path).ok()?);
    let mut tail = Vec::new();
    for line in BufReader::new(file).split(b'\n') {
        let line = line.ok()?;
        if tail.len() > 16384 {
            tail.drain(..tail.len() - 8192);
        }
        tail.extend(line);
        tail.push(b'\n');
    }
    let mut lines = tail
        .rsplit(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok());
    let last = lines.next()?;
    if last["event"] != "replay_end" {
        return None;
    }
    let reason = last["result"]["Err"].as_str()?;
    if reason == "local peer stopped" {
        return None;
    }
    if let Some(row) = lines.next()
        && row["event"] == "network_error"
        && let Some(frame) = row["frame"].as_u64()
    {
        return Some(format!("TH19 stopped at frame {frame}. {reason}"));
    }
    Some(format!("TH19 stopped. {reason}"))
}

// Before launch a failed staging attempt removes only files this attempt
// created. Once Steam starts, archive after the game releases its files.
struct Staging<'a> {
    setup: &'a Setup,
    owned: Vec<PathBuf>,
    started: bool,
}
impl Staging<'_> {
    fn create(&mut self, name: &str, data: &[u8]) -> Result<()> {
        let path = self.setup.game.join(name);
        let mut file = fs::File::create_new(&path)?;
        self.owned.push(path);
        file.write_all(data)?;
        Ok(())
    }
}
impl Drop for Staging<'_> {
    fn drop(&mut self) {
        if !self.started {
            for path in &self.owned {
                let _ = fs::remove_file(path);
            }
            let _ = fs::remove_dir(self.setup.game.join("modules"));
        }
    }
}

struct LogSetup {
    id: u64,
    host_ping_us: u64,
    auto: bool,
    delay: u8,
}

enum Mode {
    Menu(Option<u8>),
    Host(Option<u8>),
    Join(String),
    Local { full: bool },
    RoomTest { path: PathBuf, controls: bool },
}

enum Event {
    Watching,
    SavedReplays(std::result::Result<usize, String>),
    Imported(std::result::Result<usize, String>),
    GameCopy(std::result::Result<PathBuf, String>),
    Logs(PathBuf),
    Code(String),
    Status(String),
    Starting,
    Connected,
    Done(std::result::Result<Outcome, String>),
}

type Events = std::sync::mpsc::Sender<Event>;

struct Session {
    events: Events,
    folder: PathBuf,
    log_path: PathBuf,
    log: fs::File,
    match_id: Option<u64>,
    began: Instant,
}

impl Session {
    fn start(events: Events) -> Result<Self> {
        let root = directory()?;
        let folder = root.join("logs");
        fs::create_dir_all(&folder)?;
        let log_path = folder.join(format!(
            "attempt-{:016x}-session.txt",
            rand::random::<u64>()
        ));
        let log = fs::File::create_new(&log_path)?;
        println!("Logs in {}", folder.display());
        let _ = events.send(Event::Logs(log_path.clone()));
        let session = Self {
            events,
            folder,
            log_path,
            log,
            match_id: None,
            began: Instant::now(),
        };
        if let Ok(info) = fs::read_to_string(root.join("BUILD.txt"))
            && let Some(build_id) = info.lines().next()
            && !build_id.is_empty()
        {
            session.status(format!("Prismarine build {build_id}"));
        }
        session.status("Checking TH19 v1.10c and game files");
        Ok(session)
    }

    fn status(&self, message: impl Into<String>) {
        let mut line = message.into();
        let _ = writeln!(
            &self.log,
            "[{:>6.2}s] {line}",
            self.began.elapsed().as_secs_f64()
        );
        println!("{line}");
        // Keep the pacing counters in session.txt, not the launcher status bar.
        if (line.starts_with("Frame ") || line.contains("  Frame "))
            && let Some(at) = line.find("   ahead=")
        {
            line.truncate(at);
        }
        let _ = self.events.send(Event::Status(line));
    }

    fn progress(&self, update: Progress) {
        match update {
            Progress::Stage(label) => self.status(label),
            Progress::Code(code) => {
                self.status("Waiting for your friend");
                let _ = self.events.send(Event::Code(code));
            }
        }
    }

    fn finish(self, role: &str, save_replays: bool) {
        let Some(id) = self.match_id else {
            return;
        };
        let path = self.folder.join(format!("{id:016x}-session.txt"));
        drop(self.log);
        if !path.exists() && fs::rename(&self.log_path, &path).is_ok() {
            let selected = match bundle_logs(&self.folder, id, role, path.clone()) {
                Ok(archive) => {
                    if save_replays {
                        let saved = replays::import_zip(&archive).map_err(|e| e.to_string());
                        let _ = self.events.send(Event::SavedReplays(saved));
                    }
                    archive
                },
                Err(error) => {
                    eprintln!(
                        "Could not bundle logs. Separate files are in {}. {error}",
                        self.folder.display()
                    );
                    path
                }
            };
            let _ = self.events.send(Event::Logs(selected));
        } else {
            eprintln!("Session log saved as {}", self.log_path.display());
        }
    }

    async fn play_menu(
        &mut self,
        setup: &Setup,
        username: &str,
        delay: Option<u8>,
        mut cancel: oneshot::Receiver<()>,
        log_role: &mut &'static str,
    ) -> Result<Outcome> {
        let url = lobby::signal_url();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let token = rand::random::<u128>();
        let port = listener.local_addr()?.port();
        let marker = lobby_marker(port, token);
        let mut started = false;
        let mut details = None;
        let mut loaded = false;
        let result: Result<Outcome> = async {
            setup.launch(&marker, None, false, &mut started).await?;
            loaded = true;
            self.status(if url.is_some() {
                "Choose Prismarine on the TH19 title screen"
            } else {
                "Choose Prismarine on the TH19 title screen. Online rooms are unavailable without PRISMARINE_SIGNAL_URL."
            });
            let _ = self.events.send(Event::Starting);
            let (mut room, trial, role) = match lobby::serve(
                listener, token, &setup.manifest, username, setup.digest(), delay, &mut cancel, url,
            ).await? {
                lobby::Handoff::Match(room, trial, role) => (room, trial, role),
                lobby::Handoff::Replay(playback) => {
                    let _ = self.events.send(Event::Watching);
                    self.status("Starting offline replay");
                    return tokio::select! {
                        result = playback.run(|message| self.status(message)) => result,
                        _ = &mut cancel => Err("Replay stopped".into()),
                    };
                }
            };
            *log_role = if role == Role::Guest { "guest" } else { "host" };
            self.match_id = Some(trial.match_id);
            details = Some(LogSetup { id: trial.match_id, host_ping_us: trial.host_ping_us,
                auto: trial.auto, delay: trial.delay });
            let _ = self.events.send(Event::Connected);
            self.status(format!("Connected to {}   Match ID {:016x}", room.peer_name, trial.match_id));
            let outcome = trial.run(&mut room, |s| self.status(s)).await;
            let _ = tokio::time::timeout(Duration::from_secs(2), room.close()).await;
            outcome
        }.await;
        if started {
            let error = result.as_ref().err().map(ToString::to_string);
            if let Some(reason) = &error {
                self.status(format!("Menu session ended: {reason}"));
            }
            self.status("Waiting for TH19 to close before collecting logs");
            setup.collect(&self.folder, details.as_ref(), error.as_deref(), log_role, loaded.then_some(marker.as_str())).await?;
        }
        result
    }

    async fn play(
        &mut self,
        game: PathBuf,
        mode: Mode,
        mut cancel: oneshot::Receiver<()>,
        username: &str,
        log_role: &mut &'static str,
    ) -> Result<Outcome> {
        let test = matches!(mode, Mode::Local { .. } | Mode::RoomTest { .. });
        use prismarine_th19::bridge::{ROUND_LIMIT, TEST_TICKS};
        let limit = if matches!(mode, Mode::Local { full: true }) {
            ROUND_LIMIT
        } else {
            TEST_TICKS
        };
        let controls = matches!(mode, Mode::RoomTest { controls: true, .. });
        let menu = matches!(mode, Mode::Menu(_)).then_some(&*self);
        let setup = Setup::read(&game, test, menu)?;
        self.status(format!(
            "{}   {}",
            setup.manifest.build_label(),
            setup.display
        ));
        writeln!(&self.log, "Adapter {}", hex::encode(setup.digest()))?;
        if let Mode::Menu(delay) = mode {
            return self.play_menu(&setup, username, delay, cancel, log_role).await;
        }
        let mut other = None;
        let role = if matches!(mode, Mode::Join(..)) {
            Role::Guest
        } else {
            Role::Host
        };
        let delay = match &mode {
            Mode::Host(d) => *d,
            Mode::Local { full: true }
                if env::var_os("PRISMARINE_TRIAL_REPLAY").is_some()
                    && env::var("PRISMARINE_REPLAY_PROFILE").as_deref() == Ok("1")
                    && env::var("PRISMARINE_REPLAY_DELAY").as_deref() == Ok("1") =>
            {
                Some(1)
            }
            Mode::Local { full } => Some(u8::from(!full)),
            _ => None,
        };
        let pick = Pick::DEFAULTS[usize::from(role == Role::Guest)];
        let test_picks = if test {
            match env::var("PRISMARINE_TEST_PICKS") {
                Ok(raw) => serde_json::from_str::<[Pick; 2]>(&raw)?,
                Err(_) => Pick::DEFAULTS,
            }
        } else {
            Pick::DEFAULTS
        };
        let (mut room, mut second) = match mode {
            Mode::Local { .. } => {
                self.status("Local two-game WebRTC test");
                let (a, b) = local_rooms(&setup.manifest).await?;
                (a, Some(b))
            }
            Mode::RoomTest { path, .. } => {
                // Exercise the actual internet service and independent installs.
                // Only pass the code across. The rest goes over the real link.
                let guest = Setup::read(&path, true, None)?;
                if guest.game == setup.game {
                    return Err("Choose two different installations".into());
                }
                self.status(format!(
                    "Testing against {} with 75 ms extra delay each way",
                    guest.manifest.build_label()
                ));
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let host = pairing::connect(
                    &setup.manifest,
                    None,
                    |event| match event {
                        Progress::Code(code) => {
                            let _ = tx.send(code);
                        }
                        stage => self.progress(stage),
                    },
                    std::future::pending(),
                );
                let join = async {
                    let code = rx.recv().await.ok_or("Host did not create a code")?;
                    pairing::connect(&guest.manifest, Some(&code), |_| {}, std::future::pending())
                        .await
                };
                let (a, b) = tokio::try_join!(host, join)?;
                other = Some(guest);
                (a, Some(b))
            }
            request => {
                let code = match &request {
                    Mode::Join(code) => Some(code.as_str()),
                    _ => None,
                };
                self.status(if code.is_some() {
                    "Joining private room"
                } else {
                    "Creating private room"
                });
                let room = pairing::connect_named(&setup.manifest, code, username, |p| self.progress(p), async {
                    let _ = (&mut cancel).await;
                })
                .await?;
                (room, None)
            }
        };
        self.status(format!(
            "Connected to {}   {}   {}   {} ms",
            room.peer_name,
            room.peer_manifest.build_label(),
            room.route.label(),
            room.ping.as_millis()
        ));
        let mut started = false;
        let mut other_started = false;
        let mut log_setup = None;
        let result: Result<Outcome> = async {
            let (trial, guest) = if let Some(b) = &mut second {
                let (host, guest) = tokio::try_join!(
                    Trial::prepare(&mut room, Role::Host, setup.digest(), delay, limit, controls, test_picks[0]),
                    Trial::prepare(b, Role::Guest, other.as_ref().unwrap_or(&setup).digest(), None, limit, controls, test_picks[1])
                )?;
                (host, Some(guest))
            } else {
                let trial = tokio::select! {
                    _ = &mut cancel => return Err("Room cancelled".into()),
                    trial = Trial::prepare(&mut room, role, setup.digest(), delay, ROUND_LIMIT, true, pick) => trial?,
                };
                (trial, None)
            };
            log_setup = Some(LogSetup {id:trial.match_id, host_ping_us:trial.host_ping_us, auto:trial.auto, delay:trial.delay});
            self.match_id = Some(trial.match_id);
            self.status(format!("Match ID {:016x}", trial.match_id));
            self.status(format!("Host {:.1} ms   {} delay {}",trial.host_ping_us as f64 / 1000., if trial.auto {"Auto"}else{"Manual"},trial.delay));
            let _ = self.events.send(Event::Starting);
            self.status(format!("Starting TH19 with {} frames of delay", trial.delay));
            let same_folder = guest.as_ref().filter(|_| other.is_none());
            setup.launch(&trial.marker()?, same_folder, false, &mut started).await?;
            if let (Some(install), Some(guest)) = (&other, &guest) {
                install.launch(&guest.marker()?, None, true, &mut other_started).await?;
            }
            self.status("Game loaded. Waiting for character select");
            if let (Some(guest), Some(b)) = (guest, second.as_mut()) {
                let (a, b) = tokio::try_join!(
                    trial.run(&mut room, |s| self.status(s)),
                    guest.run(b, |s| self.status(format!("Guest  {s}")))
                )?;
                if a != b {
                    return Err("Final counts differ".into());
                }
                Ok(a)
            } else {
                trial.run(&mut room, |s| self.status(s)).await
            }
        }.await;
        if let Err(e) = &result {
            self.status(format!("Trial stopped. {e}"));
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), room.close()).await;
        if let Some(other) = second {
            let _ = tokio::time::timeout(Duration::from_secs(2), other.close()).await;
        }
        if started {
            self.status("Collecting match logs");
            let details = log_setup.ok_or("Missing match ID")?;
            let failure = result.as_ref().err().map(ToString::to_string);
            let first = setup
                .archive(&self.folder, &details, failure.as_deref())
                .await;
            if other_started && let Some(guest) = other {
                guest
                    .archive(&self.folder, &details, failure.as_deref())
                    .await?;
            }
            first?;
            if result.is_err()
                && let Some(reason) = ["host", "guest"]
                    .iter()
                    .find_map(|role| game_failure(&match_log(&self.folder, details.id, role)))
            {
                return Err(reason.into());
            }
        }
        result
    }
}

async fn execute(
    game: PathBuf,
    mode: Mode,
    events: Events,
    cancel: oneshot::Receiver<()>,
    username: String,
) -> Result<Outcome> {
    let mut role = if matches!(mode, Mode::Join(_)) {
        "guest"
    } else {
        "host"
    };
    let save_replays = matches!(mode, Mode::Host(_) | Mode::Join(_) | Mode::Menu(_));
    let mut session = Session::start(events)?;
    let result = session.play(game, mode, cancel, &username, &mut role).await;
    match &result {
        Ok(n) => session.status(format!("Match complete. {n}")),
        Err(e) => session.status(format!("Stopped. {e}")),
    }
    session.finish(role, save_replays);
    result
}

fn lobby_marker(port: u16, token: u128) -> String {
    // The first bridge owns the menu only. The negotiated trial supplies
    // its own authenticated endpoint, player seat and delay before select.
    let ticks = prismarine_th19::bridge::ROUND_LIMIT;
    format!("title-lobby\noffline-host-single-auto\nlive={ticks}\nhuman\ndelay=0\nbridge={port},{token:032x}\n")
}

// Local smoke test. Directory and form actions get the same offline response
// as a launch without a signaling URL. Never make a room or contact a peer.
async fn menu_test() -> Result<()> {
    use prismarine_netplay::trial::{read, send};
    use prismarine_th19::bridge::{LOBBY_VERSION, LobbyAction, LobbyReply};
    let setup = Setup::read(&game_folder(), true, None)?;
    if setup.steam.is_some() {
        return Err("Use a standalone installation for --menu-test".into());
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let token = rand::random::<u128>();
    let marker = lobby_marker(listener.local_addr()?.port(), token).replacen("title-lobby", "title-test", 1);
    let logs = directory()?.join("logs");
    fs::create_dir_all(&logs)?;
    let mut started = false;
    let result: Result<()> = async {
        setup.launch(&marker, None, false, &mut started).await?;
        let (mut stream, addr) = tokio::time::timeout(Duration::from_secs(30), listener.accept()).await??;
        if !addr.ip().is_loopback() || read::<(u32, u128)>(&mut stream).await? != (LOBBY_VERSION, token) {
            return Err("Unexpected title client".into());
        }
        send(&mut stream, &(LOBBY_VERSION, token)).await?;
        let mut library = replays::Library::default();
        for _ in 0..60 {
            match read::<LobbyAction>(&mut stream).await? {
                LobbyAction::Ping => (),
                LobbyAction::Replays => {
                    prismarine_netplay::trial::send_directory(&mut stream, &library.list()).await?;
                    continue;
                }
                LobbyAction::Watch(id) => {
                    let playback = library.watch(&mut stream, id).await?.ok_or("No such replay")?;
                    let outcome = playback.run(|s| println!("{s}")).await?;
                    println!("Replay complete. {outcome}");
                    return Ok(());
                }
                LobbyAction::Browse | LobbyAction::Queue | LobbyAction::Host(_) => {
                    send(&mut stream, &LobbyReply::Offline).await?;
                    continue;
                }
                _ => return Err("Unexpected manual menu action".into()),
            }
            let log = fs::read_to_string(setup.game.join(HOST))?;
            if ["title_draw", "lobby_draw", "hud_surface_draw", "title_test_complete"].iter().all(|event| {
                log.lines().any(|line| serde_json::from_str::<serde_json::Value>(line)
                    .is_ok_and(|row| row["event"] == *event))
            }) {
                send(&mut stream, &LobbyReply::Exit).await?;
                return Ok(());
            }
            send(&mut stream, &LobbyReply::Idle).await?;
        }
        send(&mut stream, &LobbyReply::Exit).await?;
        Err("Title navigation test did not complete".into())
    }.await;
    if started {
        setup.collect(&logs, None, None, "host", None).await?;
    }
    result
}

pub async fn run() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let Some(arg) = args.next() else {
        return ui::run().map_err(|e| e.to_string().into());
    };
    if arg == "--import-replays" {
        let mut total = 0;
        for archive in args {
            let count = replays::import_zip(Path::new(&archive))?;
            println!("{}: saved {count} replay(s)", Path::new(&archive).display());
            total += count;
        }
        if total == 0 { return Err("No new complete replays in the selected logs".into()); }
        return Ok(());
    }
    if arg == "--menu-test" {
        return menu_test().await;
    }
    let mode = if arg == "--local-test" || arg == "--match-test" {
        Mode::Local {
            full: arg == "--match-test",
        }
    } else if arg == "--room-test" || arg == "--controls-test" {
        Mode::RoomTest {
            path: args.next().ok_or("Provide the guest game folder")?.into(),
            controls: arg == "--controls-test",
        }
    } else {
        return Err("Unknown trial option".into());
    };
    let (events, _updates) = std::sync::mpsc::channel();
    let (_stop, cancel) = oneshot::channel();
    execute(game_folder(), mode, events, cancel, "Player".into())
        .await
        .map(|_| ())
}
