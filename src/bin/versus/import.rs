//! Import one seat's finalized trial stream, not its predictions or submissions.
use super::Result;
use super::replays::{Round, Tape};
use flate2::read::MultiGzDecoder;
use prismarine_th19::bridge::{Pick, REPLAY_PROFILE, initial_hash, world_hash};
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    path::Path,
};

const MAX_ENTRIES: usize = 64;
const MAX_MATCHES: u32 = 256;
const MAX_MEMBER: u64 = 512 * 1024 * 1024;
const MAX_LOG: u64 = 1024 * 1024 * 1024;
const MAX_LINE: u64 = 16 * 1024 * 1024;
const MAX_SESSION: u64 = 2 * 1024 * 1024;
const MAX_INPUTS: usize = 36_018;
const MAX_POLLS: usize = 36_256;

pub(super) fn archive(path: &Path) -> Result<Vec<Tape>> {
    let mut zip = zip::ZipArchive::new(File::open(path)?)?;
    if zip.len() > MAX_ENTRIES {
        return Err("Too many trial ZIP entries".into());
    }
    let mut logs = [None, None];
    for index in 0..zip.len() {
        let file = zip.by_index(index)?;
        for (seat, role) in ["host", "guest"].into_iter().enumerate() {
            if let Some(id) = file.name().strip_suffix(&format!("-match-{role}.jsonl.gz")) {
                let id = identifier(id)?;
                if file.is_dir() || logs[seat].replace((index, id)).is_some() {
                    return Err("Duplicate or invalid trial diagnostic entry".into());
                }
            }
        }
    }
    let seat = usize::from(logs[0].is_none());
    let (index, id) = logs[seat].ok_or("No trial diagnostic log in ZIP")?;
    if let (Some((_, host)), Some((_, guest))) = (logs[0], logs[1])
        && host != guest
    {
        return Err("Combined ZIP contains different trial IDs".into());
    }
    let session_name = format!("{id:016x}-session.txt");
    let mut session_entry = None;
    for i in 0..zip.len() {
        if zip.by_index(i)?.name() == session_name && session_entry.replace(i).is_some() {
            return Err("Duplicate trial session text".into());
        }
    }
    let mut text = String::new();
    if let Some(i) = session_entry {
        member(&mut zip, i, MAX_SESSION)?
            .take(MAX_SESSION + 1)
            .read_to_string(&mut text)?;
        if text.len() as u64 > MAX_SESSION {
            return Err("Trial session text exceeds import limits".into());
        }
    }
    let mut stream = member(&mut zip, index, MAX_MEMBER)?.take(MAX_MEMBER + 1);
    let tapes = parse(
        BufReader::new(MultiGzDecoder::new(&mut stream)),
        id,
        seat,
        &text,
    )?;
    if stream.limit() == 0 {
        return Err("Trial ZIP member exceeds import limits".into());
    }
    Ok(tapes)
}

fn member(zip: &mut zip::ZipArchive<File>, index: usize, limit: u64) -> Result<impl Read + '_> {
    let file = zip.by_index(index)?;
    if file.encrypted()
        || file.is_dir()
        || file.size() > limit
        || file.compressed_size() > MAX_MEMBER
    {
        return Err("Unsupported or oversized trial ZIP member".into());
    }
    Ok(file)
}

fn row(reader: &mut impl BufRead, remaining: &mut u64) -> Result<Option<Value>> {
    let mut bytes = Vec::new();
    let n = reader
        .take(MAX_LINE.min(*remaining) + 1)
        .read_until(b'\n', &mut bytes)? as u64;
    if n > MAX_LINE || n > *remaining {
        return Err("Trial diagnostic log exceeds import limits".into());
    }
    *remaining -= n;
    // An intact gzip may contain an interrupted adapter's final partial line.
    if bytes.last() != Some(&b'\n') {
        return Ok(None);
    }
    let value: Value = serde_json::from_slice(&bytes)?;
    if !value.is_object() || value["event"].as_str().is_none() {
        return Err("Invalid trial diagnostic record".into());
    }
    Ok(Some(value))
}

fn field<T: DeserializeOwned>(value: &Value, key: &str) -> Result<T> {
    Ok(serde_json::from_value(
        value
            .get(key)
            .ok_or_else(|| format!("Missing trial {key}"))?
            .clone(),
    )?)
}

fn identifier(text: &str) -> Result<u64> {
    if text.len() != 16
        || !text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err("Invalid trial identifier".into());
    }
    Ok(u64::from_str_radix(text, 16)?)
}

fn opponent(text: &str) -> String {
    text.lines()
        .find_map(|line| {
            let (stamp, message) = line.strip_prefix('[')?.split_once("s] Connected to ")?;
            let elapsed = stamp.trim().parse::<f64>().ok()?;
            let mut fields = message.split("   ");
            let name = fields.next()?;
            let legacy_build =
                name.rsplit_once(' ').is_some_and(|(edition, version)| {
                    matches!(
                        edition,
                        "Steam" | "Standalone" | "Large Address Aware" | "Unpacked Steam" | "Trial"
                    ) && version.starts_with('v')
                }) && matches!(fields.next(), Some("Direct" | "Relayed" | "Connecting"));
            (elapsed.is_finite()
                && elapsed >= 0.0
                && !legacy_build
                && prismarine_netplay::lobby::valid_name(name))
            .then(|| name.to_owned())
        })
        .unwrap_or_else(|| "Unknown".into())
}

// Before replay profiles, the package ID was the only record of loading
// RNG isolation. The first -arena package predates that change by one commit.
fn legacy_arena(text: &str) -> bool {
    text.lines()
        .find_map(|line| {
            let (_, message) = line.strip_prefix('[')?.split_once("s] ")?;
            message
                .strip_prefix("Prismarine build ")
                .or_else(|| message.strip_prefix("Prism build "))
        })
        .and_then(|id| id.strip_suffix("-arena"))
        .is_some_and(|rev| {
            rev.len() == 8 && rev.bytes().all(|b| b.is_ascii_hexdigit()) && rev != "e7df703c"
        })
}

fn parse(mut reader: impl BufRead, id: u64, seat: usize, session_text: &str) -> Result<Vec<Tape>> {
    let opponent = opponent(session_text);
    let legacy = legacy_arena(session_text);
    let mut remaining = MAX_LOG;
    let header = row(&mut reader, &mut remaining)?.ok_or("Missing trial header")?;
    if header["event"] != "trial_log"
        || field::<String>(&header, "role")? != ["host", "guest"][seat]
        || identifier(&field::<String>(&header, "match_id")?)? != id
    {
        return Err("Wrong trial header ID or role".into());
    }
    for key in ["launcher_error", "session_launcher_error"] {
        if let Some(error) = header.get(key)
            && !error.is_null()
            && !error.is_string()
        {
            return Err("Invalid trial launcher error".into());
        }
    }
    let (session, ordinal, split) = match (header.get("session_id"), header.get("match")) {
        (None, None) => (id, 1, false),
        (Some(session), Some(_)) => {
            let session = identifier(session.as_str().ok_or("Invalid source session ID")?)?;
            let ordinal: u32 = field(&header, "match")?;
            if ordinal == 0 || ordinal > MAX_MATCHES {
                return Err("Invalid split match ordinal".into());
            }
            let digest = hex::encode(Sha256::digest(format!(
                "prismarine-match:{session:016x}:{ordinal}"
            )));
            if identifier(&digest[..16])? != id {
                return Err("Split match ID disagrees with source session".into());
            }
            (session, ordinal, true)
        }
        _ => return Err("Incomplete split match identity".into()),
    };
    if let Some(delay) = header.get("delay")
        && !delay.as_u64().is_some_and(|d| d <= 9)
    {
        return Err("Invalid trial header delay".into());
    }
    let delay = header.get("delay").and_then(Value::as_u64);
    let mut current = Match::new(ordinal, None, false);
    let mut complete = None;
    let mut tapes = Vec::new();
    let mut next_ids = None;
    let mut first = true;
    while let Some(value) = row(&mut reader, &mut remaining)? {
        let event = value["event"].as_str().ok_or("Missing trial event")?;
        if event == "trial_log" {
            return Err("Repeated trial header".into());
        }
        if event == "network_start" {
            match value.get("replay_profile") {
                Some(profile) if profile == REPLAY_PROFILE => (),
                None if legacy => (),
                None => return Err("Older logs need the original session ZIP from a compatible -arena build with isolated loading RNG.".into()),
                Some(_) => return Err("This recording uses an unsupported TH19 replay profile.".into()),
            }
        }
        if event == "match_begin" {
            let number: u32 = field(&value, "match")?;
            if first && split && number == ordinal {
                first = false;
                continue;
            }
            if split || number != current.ordinal + 1 || number > MAX_MATCHES {
                return Err("Out-of-order trial match boundary".into());
            }
            if let Some(tape) = complete.take() {
                tapes.push(tape);
            }
            let prior_ids = next_ids.take();
            current = Match::new(number, prior_ids, prior_ids.is_none());
            first = false;
            continue;
        }
        if first && split && ordinal > 1 {
            return Err("Missing split match boundary".into());
        }
        first = false;
        if event == "desync" {
            complete = None;
            current.bad = true;
            next_ids = None;
            continue;
        }
        if event == "rematch_ready" {
            next_ids = (|| -> Result<Option<[u32; 2]>> {
                let score: [u8; 2] = field(&value, "score")?;
                if field::<u32>(&value, "next")? != current.ordinal + 1
                    || !score.contains(&2)
                    || score.iter().any(|&n| n > 2)
                    || score == [2, 2]
                    || (complete.is_some() && score != current.score)
                    || (!current.bad && complete.is_none())
                {
                    return Err("Invalid rematch handoff".into());
                }
                let ids = field(&value, "enemy_ids")?;
                Ok((!field::<bool>(&value, "leave")?).then_some(ids))
            })()
            .unwrap_or(None);
            if complete.is_none() {
                current.bad = true;
            }
            continue;
        }
        // Aftermath errors do not undo completed gameplay. Even after skipping
        // a bad match, an explicit handoff can establish the next match's IDs.
        if complete.is_some() || current.bad {
            continue;
        }
        let result = current.observe(&value, seat, delay);
        match result {
            Ok(true) => {
                let tape = Tape {
                    session,
                    ordinal: current.ordinal,
                    opponent: opponent.clone(),
                    recorded_ms: current.recorded_ms.unwrap_or_default(),
                    picks: current.picks.ok_or("Missing completed trial picks")?,
                    prior_ids: current.prior_ids,
                    rounds: std::mem::take(&mut current.rounds),
                };
                if tape.validate().is_ok() {
                    complete = Some(tape);
                } else {
                    current.bad = true;
                }
            }
            Ok(false) => (),
            Err(_) => current.bad = true,
        }
    }
    if let Some(tape) = complete {
        tapes.push(tape);
    }
    Ok(tapes)
}

struct Active {
    seed: [u32; 4],
    initial: [u8; 32],
    delay: usize,
    inputs: Vec<[u8; 2]>,
    hashes: Vec<[u8; 32]>,
    outcomes: Vec<Option<(u8, bool)>>,
    submitted: Vec<u8>,
}

struct Match {
    ordinal: u32,
    prior_ids: Option<[u32; 2]>,
    bad: bool,
    recorded_ms: Option<u64>,
    picks: Option<[Pick; 2]>,
    cards: Option<[u32; 2]>,
    delay: Option<usize>,
    score: [u8; 2],
    rounds: Vec<Round>,
    active: Option<Active>,
    reset: Option<Value>,
    selection: Option<Value>,
    match_complete: bool,
    previous: String,
}

impl Match {
    fn new(ordinal: u32, prior_ids: Option<[u32; 2]>, bad: bool) -> Self {
        Self {
            ordinal,
            prior_ids,
            bad,
            recorded_ms: None,
            picks: None,
            cards: None,
            delay: None,
            score: [0, 0],
            rounds: Vec::new(),
            active: None,
            reset: None,
            selection: None,
            match_complete: false,
            previous: String::new(),
        }
    }

    fn victory_done(&self) -> bool {
        self.rounds.last().is_none_or(|r| r.victory.len() == 60)
    }

    fn observe(&mut self, value: &Value, seat: usize, header_delay: Option<u64>) -> Result<bool> {
        let event = value["event"].as_str().ok_or("Missing trial event")?;
        if event == "desync" || event.ends_with("_error") || event.ends_with("_mismatch") {
            return Err("Unverified trial match".into());
        }
        match event {
            "selection" => {
                let tick: u32 = field(value, "tick")?;
                if self.active.is_some()
                    || !self.rounds.is_empty()
                    || self
                        .selection
                        .as_ref()
                        .is_some_and(|s| s["tick"].as_u64().is_none_or(|n| u64::from(tick) <= n))
                {
                    return Err("Out-of-order trial selection".into());
                }
                self.selection = Some(value.clone());
            }
            "round_reset" => {
                if self.active.is_some()
                    || self.rounds.is_empty()
                    || !self.victory_done()
                    || self.reset.is_some()
                    || self.score.contains(&2)
                    || field::<u32>(value, "frame")? != 1
                {
                    return Err("Invalid trial round reset".into());
                }
                self.setup_score(value)?;
                let _: [u32; 4] = field(value, "seed")?;
                self.reset = Some(value.clone());
            }
            "network_start" => self.start(value, seat, header_delay)?,
            "network_tick" => {
                let active = self.active.as_mut().ok_or("Trial tick outside a round")?;
                if field::<usize>(value, "index")? != active.submitted.len()
                    || active.submitted.len() >= MAX_POLLS
                {
                    return Err("Invalid local submission index".into());
                }
                active.submitted.push(field(value, "submitted")?);
                self.worlds(value)?;
            }
            "confirmed_knockout" | "confirmed_timeout" => self.finish_round(value, seat)?,
            "victory_input" => {
                if self.active.is_some() || self.match_complete {
                    return Err("Victory input outside victory interval".into());
                }
                let round = self
                    .rounds
                    .last_mut()
                    .ok_or("Victory input without a round")?;
                let mask: u8 = field(value, "mask")?;
                if round.victory.len() >= 60
                    || field::<usize>(value, "tick")? != round.victory.len()
                    || field::<u8>(value, "winner")? != round.winner
                    || mask & !0xf8 != 0
                {
                    return Err("Invalid trial victory input".into());
                }
                round.victory.push(mask);
            }
            "match_complete" => {
                if self.match_complete
                    || self.active.is_some()
                    || self.reset.is_some()
                    || !self.victory_done()
                    || !self.score.contains(&2)
                    || field::<[u8; 2]>(value, "score")? != self.score
                {
                    return Err("Premature trial match completion".into());
                }
                self.match_complete = true;
            }
            "replay_end" => {
                if !self.match_complete
                    || self.previous != "match_complete"
                    || value["result"] != serde_json::json!({"Ok": null})
                    || value
                        .get("match")
                        .is_some_and(|m| m.as_u64() != Some(u64::from(self.ordinal)))
                {
                    return Err("Unsuccessful trial end".into());
                }
                return Ok(true);
            }
            "network_complete" | "match_begin" | "rematch_ready" => {
                return Err("Incomplete competitive match".into());
            }
            _ => (),
        }
        self.previous = event.to_owned();
        Ok(false)
    }

    fn setup_score(&self, value: &Value) -> Result<()> {
        if field::<usize>(value, "round")? != self.rounds.len() + 1
            || field::<[u8; 2]>(value, "score")? != self.score
        {
            return Err("Invalid trial round number or score".into());
        }
        Ok(())
    }

    fn start(&mut self, value: &Value, seat: usize, header_delay: Option<u64>) -> Result<()> {
        self.setup_score(value)?;
        let delay: usize = field(value, "delay")?;
        let ticks: usize = field(value, "ticks")?;
        let picks: [Pick; 2] = field(value, "picks")?;
        let cards: [u32; 2] = field(value, "equipped_cards")?;
        let ids: [u32; 2] = field(value, "enemy_ids")?;
        let seed: [u32; 4] = field(value, "seed")?;
        let rules: prismarine_th19::versus::Rules = field(value, "rules")?;
        if self.active.is_some()
            || self.match_complete
            || self.score.contains(&2)
            || !self.victory_done()
            || self.rounds.len() >= 3
            || field::<usize>(value, "seat")? != seat
            || !field::<bool>(value, "bridge")?
            || field::<u32>(value, "frame")? != 90
            || delay > 9
            || ticks == 0
            || ticks > 36_000
            || header_delay.is_some_and(|d| d != delay as u64)
            || self.delay.is_some_and(|d| d != delay)
            || !picks.into_iter().all(Pick::valid)
            || self.picks.is_some_and(|p| p != picks)
            || cards.contains(&0)
            || self.cards.is_some_and(|c| c != cards)
            || rules != prismarine_th19::versus::Rules::default()
            || ![seed[0], seed[2]]
                .into_iter()
                .all(|s| (1..0x7fff_ffff).contains(&s))
        {
            return Err("Invalid trial round setup".into());
        }
        if let Some(reset) = self.reset.take() {
            for key in ["round", "score", "seed"] {
                if reset[key] != value[key] {
                    return Err("Trial round changed after reset".into());
                }
            }
        } else if !self.rounds.is_empty() {
            return Err("Missing trial round reset".into());
        }
        if let Some(selection) = &self.selection
            && (selection["state"]["ready"] != serde_json::json!([true, true])
                || selection["state"]["picks"] != value["picks"])
        {
            return Err("Trial choices changed after confirmation".into());
        }
        let initial = &value["initial"];
        let players = initial["players"]
            .as_array()
            .ok_or("Missing initial players")?;
        if !initial.is_object() || initial["frame"] != 90 || players.len() != 2 {
            return Err("Invalid initial trial world".into());
        }
        let _: [u32; 4] = field(initial, "rng")?;
        let _: [u8; 2] = field(initial, "inputs")?;
        for (player, pick) in players.iter().zip(picks) {
            let player: [i32; 8] = serde_json::from_value(player.clone())?;
            if player[..2] != [i32::from(pick.character), i32::from(pick.card)] {
                return Err("Loaded trial choices disagree".into());
            }
        }
        if self.rounds.is_empty() {
            self.recorded_ms = value.get("recorded_ms").and_then(Value::as_u64);
        }
        self.picks = Some(picks);
        self.cards = Some(cards);
        self.delay = Some(delay);
        self.active = Some(Active {
            seed,
            initial: initial_hash(initial, ids),
            delay,
            inputs: Vec::new(),
            hashes: Vec::new(),
            outcomes: Vec::new(),
            submitted: Vec::new(),
        });
        Ok(())
    }

    fn worlds(&mut self, value: &Value) -> Result<()> {
        let active = self
            .active
            .as_mut()
            .ok_or("Finalized worlds outside a round")?;
        let worlds = value["worlds"]
            .as_array()
            .ok_or("Missing finalized worlds")?;
        if worlds.len() > MAX_INPUTS - active.inputs.len() {
            return Err("Too many finalized trial worlds".into());
        }
        for world in worlds {
            if field::<usize>(world, "frame")? != 91 + active.inputs.len() {
                return Err("Nonconsecutive finalized trial frames".into());
            }
            active.inputs.push(field(world, "inputs")?);
            active.hashes.push(world_hash(world)?);
            active.outcomes.push(outcome(world, self.score));
        }
        Ok(())
    }

    fn finish_round(&mut self, value: &Value, seat: usize) -> Result<()> {
        if field::<usize>(value, "round")? != self.rounds.len() + 1 {
            return Err("Incorrect trial result round number".into());
        }
        self.worlds(value)?;
        let mut active = self.active.take().ok_or("Trial result without a round")?;
        let matched: usize = field(value, "matched")?;
        let winner: u8 = field(value, "winner")?;
        if matched == 0
            || matched > active.inputs.len()
            || winner > 1
            || field::<usize>(value, "victory_ticks")? != 60
            || active.outcomes[matched - 1] != Some((winner, value["event"] == "confirmed_timeout"))
        {
            return Err("Missing decisive finalized trial result".into());
        }
        active.inputs.truncate(matched);
        active.hashes.truncate(matched);
        for (i, pair) in active.inputs.iter().enumerate() {
            if i < active.delay {
                if *pair != [0, 0] {
                    return Err("Nonneutral trial delay padding".into());
                }
            } else if active.submitted.get(i - active.delay) != Some(&pair[seat]) {
                return Err("Finalized trial input disagrees with local submission".into());
            }
        }
        self.score[winner as usize] += 1;
        if field::<[u8; 2]>(value, "score")? != self.score {
            return Err("Incorrect trial round outcome score".into());
        }
        let checks = active
            .hashes
            .chunks(60)
            .map(|chunk| {
                let mut hash = Sha256::new();
                for world in chunk {
                    hash.update(world);
                }
                hash.finalize().into()
            })
            .collect();
        self.rounds.push(Round {
            seed: active.seed,
            initial: active.initial,
            inputs: active.inputs,
            checks,
            winner,
            victory: Vec::new(),
        });
        Ok(())
    }
}

fn outcome(world: &Value, mut score: [u8; 2]) -> Option<(u8, bool)> {
    let lives: [u8; 2] = field(&world["combat"], "lives").ok()?;
    if world.get("timeout").is_some_and(|t| !t.is_null()) {
        let timeout = &world["timeout"];
        let flags: u32 = field(timeout, "flags").ok()?;
        if world["native_frame"] != 18000
            || timeout["limit"] != 18000
            || timeout["remaining"] != 0
            || flags & 0x80000 == 0
            || flags & 0x300000 == 0x300000
            || !lives.into_iter().all(|n| (1..=2).contains(&n))
        {
            return None;
        }
        let winner = ((flags >> 22) & 1) as usize;
        score[winner] += 1;
        (field::<[u8; 2]>(timeout, "wins").ok()? == score).then_some((winner as u8, true))
    } else {
        let state: [u32; 2] = field(&world["combat"], "state").ok()?;
        let loser = (0..2).find(|&i| lives[i] == 0 && state[i] == 2)?;
        (lives[1 - loser] > 0).then_some(((1 - loser) as u8, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use serde_json::json;
    use std::io::{Cursor, Write};

    const ID: u64 = 0x0123456789abcdef;

    fn header(seat: usize) -> Value {
        json!({"event":"trial_log", "role":(["host","guest"][seat]),
            "match_id":format!("{ID:016x}"), "delay":0, "compact":true})
    }

    fn game(seat: usize, ordinal: u32, count: usize) -> Vec<Value> {
        let picks = json!([{"character":0,"card":0},{"character":1,"card":0}]);
        let initial = json!({"frame":90,"native_frame":90,"inputs":[0,0],"rng":[1,1,2,2],
            "players":[[0,0,0,0,0,0,0,0],[1,0,0,0,0,0,0,0]],
            "combat":{"lives":[2,2],"state":[0,0]},"ecl":"00".repeat(32)});
        let mut rows = Vec::new();
        for round in 1..=2 {
            if round > 1 {
                rows.push(json!({"event":"round_reset","round":round,"score":[1,0],
                    "frame":1,"seed":[1,1,2,2]}));
            }
            rows.push(json!({"event":"network_start","round":round,"score":[round-1,0],
                "replay_profile":REPLAY_PROFILE,
                "frame":90,"seat":seat,"bridge":true,"delay":0,"ticks":36000,
                "seed":[1,1,2,2],"picks":picks,"equipped_cards":[1,1],
                "enemy_ids":[7,8],"initial":initial,
                "rules":{"difficulty":3,"minutes":5,"wins":2,"cards":3,"lives":[2,2],"barriers":[1,1]}}));
            for i in 0..count {
                let world = json!({"frame":91+i,"inputs":[0,0],"hash":"11".repeat(16),
                    "players":[[0,0,0,0],[1,0,0,0]],"ecl":"22".repeat(16)});
                rows.push(json!({"event":"network_tick","index":i,"submitted":0,"worlds":[world]}));
            }
            // The decisive world is emitted by the terminal event, not a tick.
            rows.push(
                json!({"event":"confirmed_knockout","round":round,"score":[round,0],
                "winner":0,"matched":count+1,"victory_ticks":60,"worlds":[{
                    "frame":91+count,"inputs":[0,0],"hash":"33".repeat(16),
                    "players":[[0,0,0,0],[1,0,0,0]],"ecl":"44".repeat(16),
                    "combat":{"lives":[2,0],"state":[0,2]}}]}),
            );
            // Supply the final world's local submission on the preceding poll.
            let at = rows.len() - 1;
            rows.insert(
                at,
                json!({"event":"network_tick","index":count,"submitted":0,"worlds":[]}),
            );
            for tick in 0..60 {
                rows.push(json!({"event":"victory_input","tick":tick,"winner":0,"mask":0}));
            }
        }
        rows.push(json!({"event":"match_complete","score":[2,0]}));
        rows.push(json!({"event":"replay_end","match":ordinal,"result":{"Ok":null}}));
        rows
    }

    fn bytes(rows: &[Value]) -> Vec<u8> {
        rows.iter()
            .flat_map(|r| format!("{r}\n").into_bytes())
            .collect()
    }

    fn read(rows: &[Value], seat: usize) -> Vec<Tape> {
        parse(Cursor::new(bytes(rows)), ID, seat, "").unwrap()
    }

    #[test]
    fn recording_profile_precedes_legacy_package_metadata() {
        let arena = "[  0.00s] Prismarine build 08400fd4-arena";
        let mut rows = vec![header(0)];
        rows.extend(game(0, 1, 1));
        let load = |rows: &[Value], text: &str| parse(Cursor::new(bytes(rows)), ID, 0, text);
        assert_eq!(load(&rows, "").unwrap().len(), 1);
        for profile in [json!(null), json!("unknown")] {
            rows[1]["replay_profile"] = profile;
            assert!(load(&rows, arena).is_err());
        }
        for row in &mut rows {
            row.as_object_mut().unwrap().remove("replay_profile");
        }
        for text in [
            "",
            "[  0.00s] Prism build 06668e5f",
            "[  0.00s] Prism build e7df703c-arena",
        ] {
            assert!(load(&rows, text).is_err());
        }
        for text in [arena, "[  0.00s] Prism build 5fa9ddd0-arena"] {
            assert_eq!(load(&rows, text).unwrap().len(), 1);
        }
    }

    #[test]
    fn complete_both_seats_and_chunk_checks() {
        for seat in 0..2 {
            let mut rows = vec![header(seat)];
            rows.extend(game(seat, 1, 60));
            let tapes = read(&rows, seat);
            assert_eq!(tapes.len(), 1);
            let tape = &tapes[0];
            assert_eq!((tape.session, tape.ordinal, tape.prior_ids), (ID, 1, None));
            assert_eq!(tape.rounds[0].inputs.len(), 61);
            assert_eq!(tape.rounds[0].victory.len(), 60);
            let worlds: Vec<_> = rows
                .iter()
                .filter_map(|r| r["worlds"].as_array())
                .flatten()
                .take(61)
                .collect();
            let expected: Vec<[u8; 32]> = worlds
                .chunks(60)
                .map(|chunk| {
                    let mut digest = Sha256::new();
                    for world in chunk {
                        digest.update(world_hash(world).unwrap());
                    }
                    digest.finalize().into()
                })
                .collect();
            assert_eq!(tape.rounds[0].checks, expected);
            assert_eq!(
                tape.rounds[0].initial,
                initial_hash(&rows[1]["initial"], [7, 8])
            );
        }
    }

    #[test]
    fn skips_bad_matches_and_retains_complete_prefix() {
        let mut rows = vec![header(0)];
        rows.extend(game(0, 1, 1));
        rows.push(json!({"event":"rematch_ready","next":2,"score":[2,0],"leave":false,"enemy_ids":[123,456]}));
        rows.push(json!({"event":"match_begin","match":2}));
        rows.extend(game(0, 2, 1));
        rows.push(json!({"event":"rematch_ready","next":3,"score":[2,0],"leave":false,"enemy_ids":[789,900]}));
        rows.push(json!({"event":"match_begin","match":3}));
        rows.extend(game(0, 3, 1).into_iter().take(3));
        let tapes = read(&rows, 0);
        assert_eq!(tapes.len(), 2);
        assert_eq!(tapes[1].prior_ids, Some([123, 456]));
        let at = rows
            .iter()
            .position(|r| r["event"] == "confirmed_knockout")
            .unwrap();
        rows.insert(at, json!({"event":"desync"}));
        let tapes = read(&rows, 0);
        assert_eq!(tapes.len(), 1);
        assert_eq!(tapes[0].ordinal, 2);
        assert_eq!(tapes[0].prior_ids, Some([123, 456]));
    }

    #[test]
    fn rejects_bad_setup_frames_results_and_victory() {
        let mut original = vec![header(0)];
        original.extend(game(0, 1, 1));
        for (event, key, bad) in [
            ("network_start", "seat", json!(1)),
            ("network_start", "bridge", json!(false)),
            ("network_start", "seed", json!([0, 0, 2, 2])),
            ("network_tick", "index", json!(4)),
            ("confirmed_knockout", "matched", json!(99)),
            ("confirmed_knockout", "winner", json!(1)),
            ("confirmed_knockout", "score", json!([2, 0])),
            ("victory_input", "tick", json!(1)),
            ("victory_input", "mask", json!(1)),
            ("match_complete", "score", json!([1, 0])),
        ] {
            let mut rows = original.clone();
            let r = rows.iter_mut().find(|r| r["event"] == event).unwrap();
            r[key] = bad;
            assert!(read(&rows, 0).is_empty(), "{event}.{key}");
        }
        let mut rows = original;
        rows[2]["worlds"][0]["frame"] = json!(92);
        assert!(read(&rows, 0).is_empty());
    }

    #[test]
    fn strict_identity_and_partial_final_line() {
        let mut rows = vec![header(0)];
        rows.extend(game(0, 1, 1));
        let mut data = bytes(&rows);
        data.extend_from_slice(b"{\"event\":");
        assert_eq!(parse(Cursor::new(data), ID, 0, "").unwrap().len(), 1);
        rows[0]["role"] = json!("guest");
        assert!(parse(Cursor::new(bytes(&rows)), ID, 0, "").is_err());
        rows[0] = header(0);
        rows[0]["session_id"] = json!(format!("{ID:016x}"));
        rows[0]["match"] = json!(2);
        assert!(parse(Cursor::new(bytes(&rows)), ID, 0, "").is_err());
    }

    #[test]
    fn split_match_has_original_identity_and_no_prior_ids() {
        let id =
            identifier(&hex::encode(Sha256::digest(format!("prismarine-match:{ID:016x}:2")))[..16])
                .unwrap();
        let mut h = header(1);
        h["match_id"] = json!(format!("{id:016x}"));
        h["session_id"] = json!(format!("{ID:016x}"));
        h["match"] = json!(2);
        let mut rows = vec![h, json!({"event":"match_begin","match":2})];
        rows.extend(game(1, 2, 1));
        let tapes = parse(Cursor::new(bytes(&rows)), id, 1, "").unwrap();
        assert_eq!(tapes.len(), 1);
        assert_eq!(
            (tapes[0].session, tapes[0].ordinal, tapes[0].prior_ids),
            (ID, 2, None)
        );
    }

    #[test]
    fn applied_inputs_are_not_delayed_again_and_suffix_is_discarded() {
        let mut rows = vec![header(0)];
        rows.extend(game(0, 1, 1));
        rows[0]["delay"] = json!(1);
        for r in &mut rows {
            match r["event"].as_str().unwrap() {
                "network_start" => r["delay"] = json!(1),
                "network_tick" => r["submitted"] = json!(128),
                "confirmed_knockout" => {
                    r["worlds"][0]["inputs"] = json!([128, 64]);
                    let mut suffix = r["worlds"][0].clone();
                    suffix["frame"] = json!(93);
                    suffix["inputs"] = json!([1, 2]);
                    r["worlds"].as_array_mut().unwrap().push(suffix);
                }
                _ => (),
            }
        }
        let tapes = read(&rows, 0);
        assert_eq!(tapes.len(), 1);
        assert_eq!(tapes[0].rounds[0].inputs, vec![[0, 0], [128, 64]]);
        assert_eq!(tapes[0].rounds[0].checks.len(), 1);
        rows[2]["worlds"][0]["inputs"] = json!([128, 0]);
        assert!(read(&rows, 0).is_empty());
    }

    #[test]
    fn timeout_requires_decisive_native_evidence() {
        let mut rows = vec![header(0)];
        rows.extend(game(0, 1, 1));
        for r in &mut rows {
            if r["event"] == "confirmed_knockout" {
                r["event"] = json!("confirmed_timeout");
                let score = r["score"].clone();
                let world = &mut r["worlds"][0];
                world["combat"] = json!({"lives":[2,1], "state":[0,0]});
                world["native_frame"] = json!(18000);
                world["timeout"] =
                    json!({"flags":0x80000, "limit":18000, "remaining":0, "wins":score});
            }
        }
        assert_eq!(read(&rows, 0).len(), 1);
        let end = rows
            .iter_mut()
            .find(|r| r["event"] == "confirmed_timeout")
            .unwrap();
        end["worlds"][0]["timeout"]["wins"] = json!([0, 0]);
        assert!(read(&rows, 0).is_empty());
    }

    #[test]
    fn incomplete_and_desynced_are_not_completed_by_markers() {
        let mut rows = vec![header(0)];
        rows.extend(game(0, 1, 1));
        let mut partial = rows.clone();
        partial.pop();
        assert!(read(&partial, 0).is_empty());
        let mut partial = rows.clone();
        partial.retain(|r| r["event"] != "victory_input" || r["tick"] != 59);
        assert!(read(&partial, 0).is_empty());
        rows.push(json!({"event":"replay_end", "result":{"Err":"teardown failed"}}));
        assert_eq!(read(&rows, 0).len(), 1);
        rows.push(json!({"event":"desync"}));
        assert!(read(&rows, 0).is_empty());
    }

    #[test]
    fn full_worlds_use_the_same_import_path() {
        let mut rows = vec![header(0)];
        rows.extend(game(0, 1, 1));
        rows[0]["compact"] = json!(false);
        for r in &mut rows {
            if let Some(worlds) = r["worlds"].as_array_mut() {
                for world in worlds {
                    world.as_object_mut().unwrap().remove("hash");
                    world["ecl"] = json!("00".repeat(32));
                    world["rng"] = json!([1, 1, 2, 2]);
                }
            }
        }
        let tapes = read(&rows, 0);
        assert_eq!(tapes.len(), 1);
        let mut expected = Sha256::new();
        for world in rows
            .iter()
            .filter_map(|r| r["worlds"].as_array())
            .flatten()
            .take(2)
        {
            expected.update(world_hash(world).unwrap());
        }
        assert_eq!(
            tapes[0].rounds[0].checks[0],
            <[u8; 32]>::from(expected.finalize())
        );
    }

    #[test]
    fn opponent_distinguishes_legacy_builds_from_names() {
        assert_eq!(
            opponent("[ 31.86s] Connected to Standalone v1.10c   Direct   35 ms"),
            "Unknown"
        );
        for build in [
            "Steam v1.10c",
            "Standalone v1.10c",
            "Large Address Aware v1.10c",
            "Unpacked Steam v1.10c",
            "Standalone v1.00a",
            "Steam v1.00a",
            "Unpacked Steam v1.00a",
            "Trial v0.01a",
            "Trial v0.02a",
        ] {
            for route in ["Direct", "Relayed", "Connecting"] {
                assert_eq!(
                    opponent(&format!("[ 31.86s] Connected to {build}   {route}   35 ms")),
                    "Unknown",
                    "legacy {build} via {route}"
                );
                assert_eq!(
                    opponent(&format!(
                        "[ 31.86s] Connected to prismatic   {build}   {route}   31 ms"
                    )),
                    "prismatic"
                );
            }
        }
        for name in [
            "prismatic",
            "Steam",
            "Standalone",
            "Large Address Aware",
            "Steam v1.10c",
            "Standalone v1.10c",
            "A B",
            "Direct",
            "Player_1.-",
        ] {
            assert_eq!(opponent(&format!("[ 2.00s] Connected to {name}")), name);
            assert_eq!(
                opponent(&format!(
                    "[ 2.00s] Connected to {name}   Steam v1.10c   Direct   31 ms"
                )),
                name
            );
            assert_eq!(
                opponent(&format!(
                    "[ 2.00s] Connected to {name}   Match ID 0123456789abcdef"
                )),
                name
            );
        }
        assert_eq!(
            opponent(concat!(
                "[ 31.86s] Connected to Standalone v1.10c   Direct   35 ms\n",
                "[ 32.00s] Connected to prismatic   Match ID 0123456789abcdef"
            )),
            "prismatic"
        );
    }

    #[test]
    fn names_and_stream_limits() {
        assert_eq!(
            opponent("[  2.00s] Connected to A B   Standalone v1.10c   Direct   1 ms"),
            "A B"
        );
        assert_eq!(opponent("[  2.00s] Connected to Guest"), "Guest");
        assert_eq!(
            opponent("[  2.00s] Connected to bad/name   Steam"),
            "Unknown"
        );
        assert_eq!(opponent("unrelated Connected to Someone"), "Unknown");
        let mut budget = 4;
        assert!(row(&mut Cursor::new(b"12345\n"), &mut budget).is_err());
    }

    fn zip_bytes(entries: &[(&str, Vec<u8>)], deflate: bool) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let method = if deflate {
            zip::CompressionMethod::Deflated
        } else {
            zip::CompressionMethod::Stored
        };
        let options = zip::write::SimpleFileOptions::default().compression_method(method);
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn stored_deflated_and_combined_archives() {
        let mut rows = vec![header(0)];
        rows.extend(game(0, 1, 1));
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        gzip.write_all(&bytes(&rows)).unwrap();
        let gzip = gzip.finish().unwrap();
        let name = format!("{ID:016x}-match-host.jsonl.gz");
        let guest = format!("{ID:016x}-match-guest.jsonl.gz");
        let session = format!("{ID:016x}-session.txt");
        for deflate in [false, true] {
            let entries = vec![
                (name.as_str(), gzip.clone()),
                (guest.as_str(), b"unused".to_vec()),
                (
                    session.as_str(),
                    b"[ 1.00s] Connected to Peer   Standalone".to_vec(),
                ),
            ];
            let file = tempfile::NamedTempFile::new().unwrap();
            std::fs::write(file.path(), zip_bytes(&entries, deflate)).unwrap();
            let tapes = archive(file.path()).unwrap();
            assert_eq!(tapes.len(), 1);
            assert_eq!(tapes[0].opponent, "Peer");
        }
    }

    #[test]
    fn crc_failure_is_not_a_partial_recording() {
        let entries = [("data", b"contents".to_vec())];
        let mut data = zip_bytes(&entries, false);
        let offset = {
            let mut zip = zip::ZipArchive::new(Cursor::new(&data)).unwrap();
            let offset = zip.by_index(0).unwrap().data_start();
            offset as usize
        };
        data[offset] ^= 1; // Change the payload without updating ZIP metadata.
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), data).unwrap();
        let mut zip = zip::ZipArchive::new(File::open(file.path()).unwrap()).unwrap();
        assert!(
            member(&mut zip, 0, MAX_MEMBER)
                .unwrap()
                .read_to_end(&mut Vec::new())
                .is_err()
        );
    }
}
