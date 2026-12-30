use super::*;
use prismarine_netplay::{
    compatibility::identify,
    lobby::{Entry, Listing, RoomPlan, valid_name},
    rooms::{self, ConnectedRoom, Invite},
    trial::{read, send, send_directory},
};
use prismarine_th19::{
    bridge::{LOBBY_VERSION, LobbyAction, LobbyReply, ROUND_LIMIT, RoomSummary},
    versus::Rules,
};
use sha2::{Digest, Sha256};
use tokio::{net::TcpListener, sync::oneshot, time::timeout};

struct Config {
    url: String,
    manifest: Manifest,
    username: String,
    adapter: [u8; 32],
    delay: Option<u8>,
}

enum Work {
    Browse,
    Host(String),
    Join(Entry),
    Queue,
}

enum Finished {
    Rooms(Vec<Entry>),
    Ready(Prepared),
}

// The receiver may disappear after a successful prepare but before Ready is sent.
struct PendingRoom(Option<ConnectedRoom>);

impl Drop for PendingRoom {
    fn drop(&mut self) {
        if let Some(room) = self.0.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move { room.close().await });
        }
    }
}

struct Prepared {
    room: PendingRoom,
    trial: Trial,
    role: Role,
}

struct Job {
    // Dropping the sender signals the worker even if serve exits on socket I/O.
    _cancel: oneshot::Sender<()>,
    result: oneshot::Receiver<Result<Finished>>,
}

impl Job {
    fn start(config: std::sync::Arc<Config>, work: Work) -> Self {
        let (cancel, stop) = oneshot::channel();
        let (publish, result) = oneshot::channel();
        tokio::spawn(async move {
            let _ = publish.send(Box::pin(config.run(work, stop)).await);
        });
        Self {
            _cancel: cancel,
            result,
        }
    }
}

fn menu_title(title: &str) -> bool {
    title.is_ascii() && valid_name(title)
}

fn room_id(entry: &Entry) -> u64 {
    let digest = Sha256::digest(entry.code.to_ascii_lowercase().as_bytes());
    u64::from_le_bytes(digest[..8].try_into().expect("eight digest bytes"))
}

fn blocked(listing: &Listing, manifest: &Manifest) -> Option<&'static str> {
    if listing.rules != Rules::default() {
        Some("Choose a room with default rules")
    } else if listing.balance != manifest.balance_label() {
        Some("Match the room's balance patch")
    } else if !listing.compatible(manifest) {
        Some("Match the room's game build and files")
    } else {
        None
    }
}

fn summaries(entries: &[Entry], manifest: &Manifest) -> Vec<RoomSummary> {
    let ids: Vec<_> = entries.iter().map(room_id).collect();
    entries
        .iter()
        .zip(ids.iter().copied())
        .map(|(entry, id)| {
            let listing = &entry.listing;
            let version = identify(listing.executable)
                .map_or("Unknown", |build| build.version.trim_start_matches('v'));
            let patch = match listing.balance.as_str() {
                "Th19Balance" => " + Balance",
                "Th19BalanceTest" => " + Balance Test",
                "Patched" => " + Patched",
                _ => "",
            };
            let blocked = if ids.iter().filter(|&&other| other == id).count() > 1 {
                Some("Refresh and choose another room")
            } else {
                blocked(listing, manifest)
            };
            RoomSummary {
                id,
                title: listing.name.clone(),
                version: format!("{version}{patch}"),
                blocked: blocked.map(str::to_owned),
            }
        })
        .collect()
}

fn compatible_entry<'a>(entries: &'a [Entry], id: u64, manifest: &Manifest) -> Option<&'a Entry> {
    let mut matches = entries.iter().filter(|entry| room_id(entry) == id);
    let entry = matches.next()?;
    (matches.next().is_none() && blocked(&entry.listing, manifest).is_none()).then_some(entry)
}

fn fresh_entry<'a>(entries: &'a [Entry], selected: &Entry, manifest: &Manifest) -> Option<&'a Entry> {
    compatible_entry(entries, room_id(selected), manifest).filter(|entry| {
        entry.code.eq_ignore_ascii_case(&selected.code) && entry.listing == selected.listing
    })
}

impl Config {
    fn host(&self, title: String) -> RoomPlan {
        let rules = Rules::default();
        RoomPlan {
            name: self.username.clone(),
            public: Some(Listing::new(title, &self.manifest, rules)),
            ..RoomPlan::private(Role::Host, Invite::generate())
        }
    }

    fn join(&self, entry: Entry) -> Result<RoomPlan> {
        Ok(RoomPlan {
            name: self.username.clone(),
            public: Some(entry.listing),
            ..RoomPlan::private(Role::Guest, Invite::parse(&entry.code)?)
        })
    }

    async fn run(&self, work: Work, mut stop: oneshot::Receiver<()>) -> Result<Finished> {
        let plan = match work {
            Work::Host(title) => self.host(title),
            Work::Join(selected) => {
                let entries = tokio::select! {
                    biased;
                    _ = &mut stop => return Err(rooms::RoomError::Cancelled.into()),
                    result = rooms::browse(&self.url) => result?,
                };
                let entry = fresh_entry(&entries, &selected, &self.manifest)
                    .ok_or("The public room changed or is no longer joinable. Refresh the directory.")?;
                self.join(entry.clone())?
            }
            Work::Browse | Work::Queue => {
                let entries = tokio::select! {
                    biased;
                    _ = &mut stop => return Err(rooms::RoomError::Cancelled.into()),
                    result = rooms::browse(&self.url) => result?,
                };
                if matches!(work, Work::Browse) {
                    return Ok(Finished::Rooms(entries));
                }
                match entries.into_iter().find(|entry| blocked(&entry.listing, &self.manifest).is_none()) {
                    Some(entry) => self.join(entry)?,
                    None => self.host("Quick Match".into()),
                }
            }
        };
        let role = plan.role;
        // Let open handle cancellation so it can close a partially connected peer.
        let mut room = PendingRoom(Some(
            rooms::open(&self.url, plan, &self.manifest, async {
                let _ = (&mut stop).await;
            })
            .await?,
        ));
        let seat = usize::from(role == Role::Guest);
        let trial = tokio::select! {
            biased;
            _ = &mut stop => return Err(rooms::RoomError::Cancelled.into()),
            result = Trial::prepare(
                room.0.as_mut().expect("connected room"),
                role,
                self.adapter,
                if role == Role::Host { self.delay } else { None },
                ROUND_LIMIT,
                true,
                Pick::DEFAULTS[seat],
            ) => result?,
        };
        Ok(Finished::Ready(Prepared { room, trial, role }))
    }
}

pub(super) fn signal_url() -> Option<String> {
    env::var("PRISMARINE_SIGNAL_URL").ok().filter(|url| !url.is_empty())
}

pub(super) enum Handoff {
    Match(ConnectedRoom, Trial, Role),
    Replay(replays::Playback),
}

pub(super) async fn serve(
    listener: TcpListener,
    token: u128,
    manifest: &Manifest,
    username: &str,
    adapter: [u8; 32],
    delay: Option<u8>,
    cancel: &mut oneshot::Receiver<()>,
    url: Option<String>,
) -> Result<Handoff> {
    if !valid_name(username) {
        return Err("Invalid lobby username".into());
    }
    let config = url.map(|url| {
        std::sync::Arc::new(Config {
            url,
            manifest: manifest.clone(),
            username: username.into(),
            adapter,
            delay,
        })
    });
    let mut stream = tokio::select! {
        biased;
        _ = &mut *cancel => return Err(rooms::RoomError::Cancelled.into()),
        result = async {
            let (mut stream, addr) = timeout(Duration::from_secs(90), listener.accept()).await??;
            if !addr.ip().is_loopback() {
                return Err("Non-local lobby client".into());
            }
            stream.set_nodelay(true)?;
            let hello: (u32, u128) = read(&mut stream).await?;
            if hello != (LOBBY_VERSION, token) {
                return Err("Wrong lobby token or protocol".into());
            }
            send(&mut stream, &hello).await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(stream)
        } => result?,
    };
    drop(listener);

    let mut library = replays::Library::default();
    let mut entries = Vec::<Entry>::new();
    let mut job: Option<Job> = None;
    let mut state = LobbyReply::Idle;
    loop {
        let action: LobbyAction = tokio::select! {
            biased;
            _ = &mut *cancel => return Err(rooms::RoomError::Cancelled.into()),
            result = read(&mut stream) => result?,
        };
        match action {
            LobbyAction::Ping => {
                send(&mut stream, &LobbyReply::Idle).await?;
                continue;
            }
            LobbyAction::Quit => {
                drop(job.take());
                send(&mut stream, &LobbyReply::Exit).await?;
                return Err(rooms::RoomError::Cancelled.into());
            }
            LobbyAction::Cancel => {
                drop(job.take());
                entries.clear();
                state = LobbyReply::Idle;
            }
            _ if job.is_some() => {
                use oneshot::error::TryRecvError;
                match job.as_mut().expect("active job").result.try_recv() {
                    Err(TryRecvError::Empty) => {}
                    Ok(Ok(Finished::Ready(mut ready))) => {
                        let reply = LobbyReply::Ready {
                            seat: u8::from(ready.role == Role::Guest),
                            delay: ready.trial.delay,
                            port: ready.trial.listener.local_addr()?.port(),
                            token: ready.trial.token,
                        };
                        tokio::select! {
                            biased;
                            _ = &mut *cancel => return Err(rooms::RoomError::Cancelled.into()),
                            result = send(&mut stream, &reply) => result?,
                        }
                        return Ok(Handoff::Match(
                            ready.room.0.take().expect("prepared room"),
                            ready.trial,
                            ready.role,
                        ));
                    }
                    Ok(Ok(Finished::Rooms(found))) => {
                        state = LobbyReply::Rooms(summaries(&found, manifest));
                        entries = found;
                        job = None;
                    }
                    Ok(Err(_)) | Err(TryRecvError::Closed) => {
                        state = LobbyReply::Failed;
                        job = None;
                    }
                }
            }
            LobbyAction::Poll => {}
            LobbyAction::Replays => {
                state = tokio::select! {
                    _ = &mut *cancel => return Err(rooms::RoomError::Cancelled.into()),
                    reply = library.refresh() => reply,
                };
            }
            LobbyAction::Watch(id) => {
                if let Some(replay) = library.watch(&mut stream, id).await? {
                    return Ok(Handoff::Replay(replay));
                }
                continue;
            }
            _ if config.is_none() => state = LobbyReply::Offline,
            action => {
                let config = config.as_ref().expect("configured lobby");
                let work = match action {
                    LobbyAction::Browse => Some(Work::Browse),
                    LobbyAction::Host(title) if menu_title(&title) => Some(Work::Host(title)),
                    LobbyAction::Join(id) => {
                        compatible_entry(&entries, id, manifest).cloned().map(Work::Join)
                    }
                    LobbyAction::Queue => Some(Work::Queue),
                    _ => None,
                };
                if let Some(work) = work {
                    if !matches!(work, Work::Join(_)) {
                        entries.clear();
                    }
                    job = Some(Job::start(config.clone(), work));
                    state = LobbyReply::Waiting;
                } else {
                    state = LobbyReply::Failed;
                }
            }
        }
        tokio::select! {
            biased;
            _ = &mut *cancel => return Err(rooms::RoomError::Cancelled.into()),
            result = send_directory(&mut stream, &state) => result?,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prismarine_netplay::{
        compatibility::{Fingerprint, PROTOCOL_REVISION, SIMULATION_REVISION},
        room_server::{ServerConfig, router},
    };
    use std::net::SocketAddr;
    use tokio::{io::AsyncReadExt, net::TcpStream};

    fn manifest() -> Manifest {
        Manifest {
            protocol: PROTOCOL_REVISION,
            simulation: SIMULATION_REVISION,
            executable: Fingerprint(
                hex::decode("8918fb39d511c9906ef769c6dd2761e7cb44ded5b7c4c1cd99c8992d12c078e9")
                    .unwrap()
                    .try_into()
                    .unwrap(),
            ),
            game_data: Fingerprint([1; 32]),
            patch_engine: None,
            patch_settings: Fingerprint([2; 32]),
            patches: vec![],
        }
    }

    async fn client(addr: SocketAddr, token: u128) -> Result<TcpStream> {
        let mut stream = TcpStream::connect(addr).await?;
        stream.set_nodelay(true)?;
        send(&mut stream, &(LOBBY_VERSION, token)).await?;
        assert_eq!(read::<(u32, u128)>(&mut stream).await?, (LOBBY_VERSION, token));
        Ok(stream)
    }

    async fn request(stream: &mut TcpStream, action: LobbyAction) -> Result<LobbyReply> {
        send(stream, &action).await?;
        Ok(timeout(Duration::from_secs(2), read(stream)).await??)
    }

    async fn poll_until_not_waiting(stream: &mut TcpStream) -> Result<LobbyReply> {
        loop {
            let reply = request(stream, LobbyAction::Poll).await?;
            if reply != LobbyReply::Waiting {
                return Ok(reply);
            }
            sleep(Duration::from_millis(20)).await;
        }
    }

    async fn wait_for_listing(url: &str, expected: Option<&str>) -> Result<()> {
        timeout(Duration::from_secs(5), async {
            loop {
                let entries = rooms::browse(url).await?;
                if match expected {
                    Some(title) => entries.iter().any(|entry| entry.listing.name == title),
                    None => entries.is_empty(),
                } {
                    return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(());
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn named_lobby_clients_cancel_then_host_browse_and_join() -> Result<()> {
        exercise_lobby(false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn queue_hosts_an_empty_lobby_then_matches_a_second_player() -> Result<()> {
        exercise_lobby(true).await
    }

    async fn exercise_lobby(queue: bool) -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("ws://{}/v1/signal", listener.local_addr()?);
        let server = axum::serve(listener, router(ServerConfig::default()));
        let host_listener = TcpListener::bind("127.0.0.1:0").await?;
        let guest_listener = TcpListener::bind("127.0.0.1:0").await?;
        let (host_addr, guest_addr) = (host_listener.local_addr()?, guest_listener.local_addr()?);
        let install = manifest();
        let (_host_stop, mut host_cancel) = oneshot::channel();
        let (_guest_stop, mut guest_cancel) = oneshot::channel();
        let host = Box::pin(serve(
            host_listener,
            101,
            &install,
            "Mystia",
            [3; 32],
            Some(4),
            &mut host_cancel,
            Some(url.clone()),
        ));
        let guest = Box::pin(serve(
            guest_listener,
            202,
            &install,
            "Yukari",
            [3; 32],
            Some(8),
            &mut guest_cancel,
            Some(url.clone()),
        ));
        let adapters = async {
            let (mut host, mut guest) =
                tokio::try_join!(client(host_addr, 101), client(guest_addr, 202))?;
            assert_eq!(
                request(&mut host, LobbyAction::Host("Cancelled Room".into())).await?,
                LobbyReply::Waiting
            );
            wait_for_listing(&url, Some("Cancelled Room")).await?;
            assert_eq!(
                request(&mut host, LobbyAction::Cancel).await?,
                LobbyReply::Idle
            );
            wait_for_listing(&url, None).await?;

            let title = if queue {
                "Quick Match"
            } else {
                "Moonlight Versus"
            };
            let create = if queue {
                LobbyAction::Queue
            } else {
                LobbyAction::Host(title.into())
            };
            assert_eq!(request(&mut host, create).await?, LobbyReply::Waiting);
            assert_eq!(
                request(&mut host, LobbyAction::Ping).await?,
                LobbyReply::Idle
            );
            wait_for_listing(&url, Some(title)).await?;
            assert_eq!(
                request(&mut guest, LobbyAction::Browse).await?,
                LobbyReply::Waiting
            );
            let LobbyReply::Rooms(rooms) = poll_until_not_waiting(&mut guest).await? else {
                panic!("expected the public directory");
            };
            let [room] = rooms.as_slice() else {
                panic!("expected one room, got {rooms:?}");
            };
            assert_eq!(room.title, title);
            assert_eq!(room.version, "1.10c");
            assert_eq!(room.blocked, None);
            assert_eq!(
                request(&mut guest, LobbyAction::Join(room.id ^ 1)).await?,
                LobbyReply::Failed
            );
            let join = if queue {
                LobbyAction::Queue
            } else {
                LobbyAction::Join(room.id)
            };
            assert_eq!(request(&mut guest, join).await?, LobbyReply::Waiting);
            tokio::try_join!(
                poll_until_not_waiting(&mut host),
                poll_until_not_waiting(&mut guest)
            )
        };
        let exercise = async {
            let (
                Handoff::Match(host_room, host_trial, host_role),
                Handoff::Match(guest_room, guest_trial, guest_role),
                (host_reply, guest_reply),
            ) = tokio::try_join!(host, guest, adapters)? else { panic!("expected live matches") };
            assert_eq!((host_role, guest_role), (Role::Host, Role::Guest));
            assert_eq!(host_room.peer_name, "Yukari");
            assert_eq!(guest_room.peer_name, "Mystia");
            assert_eq!(host_trial.match_id, guest_trial.match_id);
            for (seat, trial, reply) in [(0, host_trial, host_reply), (1, guest_trial, guest_reply)]
            {
                assert_eq!(trial.delay, 4);
                assert_eq!(
                    reply,
                    LobbyReply::Ready {
                        seat,
                        delay: 4,
                        port: trial.listener.local_addr()?.port(),
                        token: trial.token
                    }
                );
            }
            tokio::join!(host_room.close(), guest_room.close());
            Ok(())
        };
        tokio::select! {
            result = server => { result?; Err("Loopback room server stopped early".into()) }
            result = timeout(Duration::from_secs(20), Box::pin(exercise)) => result?,
        }
    }

    #[tokio::test]
    async fn offline_lobby_rejects_network_actions_and_keeps_bridge_open() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let install = manifest();
        let (_stop, mut cancel) = oneshot::channel();
        let launcher = async {
            let result = serve(
                listener,
                303,
                &install,
                "Mystia",
                [3; 32],
                None,
                &mut cancel,
                None,
            )
            .await;
            assert!(
                matches!(result, Err(error) if matches!(error.downcast_ref::<rooms::RoomError>(), Some(rooms::RoomError::Cancelled)))
            );
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        };
        let adapter = async {
            let mut stream = client(addr, 303).await?;
            assert_eq!(request(&mut stream, LobbyAction::Watch(123)).await?, LobbyReply::Failed);
            assert!(matches!(request(&mut stream, LobbyAction::Replays).await?, LobbyReply::Replays(_)));
            for action in [
                LobbyAction::Browse,
                LobbyAction::Host("Offline Room".into()),
                LobbyAction::Join(0),
                LobbyAction::Queue,
            ] {
                assert_eq!(request(&mut stream, action).await?, LobbyReply::Offline);
                assert_eq!(request(&mut stream, LobbyAction::Poll).await?, LobbyReply::Offline);
                assert_eq!(request(&mut stream, LobbyAction::Ping).await?, LobbyReply::Idle);
                assert_eq!(request(&mut stream, LobbyAction::Cancel).await?, LobbyReply::Idle);
                assert_eq!(request(&mut stream, LobbyAction::Poll).await?, LobbyReply::Idle);
            }
            assert_eq!(
                request(&mut stream, LobbyAction::Quit).await?,
                LobbyReply::Exit
            );
            assert_eq!(stream.read(&mut [0; 1]).await?, 0);
            Ok(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(launcher, adapter)
        })
        .await??;
        Ok(())
    }

    fn entry(id: usize, title: &str, manifest: &Manifest) -> Entry {
        Entry {
            code: format!("{id:032x}"),
            listing: Listing::new(title.into(), manifest, Rules::default()),
        }
    }

    #[test]
    fn directory_includes_incompatible_listings_with_reasons() {
        let install = manifest();
        let stock = entry(1, "Café", &install);
        let mut balance = entry(2, "Balance Room", &install);
        balance.listing.balance = "Th19Balance".into();
        let mut other_install = install.clone();
        other_install.game_data = Fingerprint([4; 32]);
        let files = entry(3, "Other Files", &other_install);
        let mut rules = entry(4, "Other Rules", &install);
        rules.listing.rules.wins = 1;
        let entries = [stock, balance, files, rules];
        assert!(entries.iter().all(|entry| entry.listing.valid()));

        let rooms = summaries(&entries, &install);
        assert_eq!(rooms.len(), entries.len());
        assert_eq!(rooms[0].title, "Café");
        assert_eq!(rooms[0].version, "1.10c");
        assert_eq!(rooms[1].version, "1.10c + Balance");
        assert_eq!(rooms[0].blocked, None);
        for (room, reason) in rooms[1..].iter().zip([
            "Match the room's balance patch",
            "Match the room's game build and files",
            "Choose a room with default rules",
        ]) {
            assert_eq!(room.blocked.as_deref(), Some(reason));
            assert!(compatible_entry(&entries, room.id, &install).is_none());
        }
    }

    #[test]
    fn room_lookup_rejects_stale_and_ambiguous_selections() {
        let install = manifest();
        let selected = entry(10, "Same Title", &install);
        let other = entry(11, "Same Title", &install);
        let id = room_id(&selected);
        let entries = [other.clone(), selected.clone()];
        assert_eq!(
            compatible_entry(&entries, id, &install).unwrap().code,
            selected.code
        );
        assert!(fresh_entry(&entries, &selected, &install).is_some());
        assert!(fresh_entry(&[other], &selected, &install).is_none());

        let changed = entry(10, "Renamed", &install);
        assert!(fresh_entry(&[changed], &selected, &install).is_none());

        let mut duplicate = selected.clone();
        duplicate.code.make_ascii_uppercase();
        let ambiguous = [selected.clone(), duplicate];
        assert!(fresh_entry(&ambiguous, &selected, &install).is_none());
        assert!(
            summaries(&ambiguous, &install)
                .iter()
                .all(|room| room.blocked.is_some())
        );
    }

    #[tokio::test]
    async fn full_directory_fits_launcher_local_frame() -> Result<()> {
        let install = manifest();
        let title = "𐐀".repeat(24);
        let entries: Vec<_> = (0..prismarine_netplay::lobby::LIMIT)
            .map(|id| {
                let mut entry = entry(id, &title, &install);
                entry.listing.balance = "Th19BalanceTest".into();
                entry
            })
            .collect();
        assert!(entries.iter().all(|entry| entry.listing.valid()));
        let reply = LobbyReply::Rooms(summaries(&entries, &install));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = async {
            let (mut stream, _) = listener.accept().await?;
            send_directory(&mut stream, &reply).await
        };
        let client = async {
            use bincode::Options;
            let mut stream = TcpStream::connect(addr).await?;
            let len = stream.read_u16_le().await? as usize;
            assert!(len <= prismarine_th19::bridge::DIRECTORY_LIMIT);
            let mut bytes = vec![0; len];
            stream.read_exact(&mut bytes).await?;
            assert_eq!(bincode::DefaultOptions::new().deserialize::<LobbyReply>(&bytes)?, reply);
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        };
        timeout(Duration::from_secs(5), async { tokio::try_join!(server, client) }).await??;
        Ok(())
    }

    #[test]
    fn native_menu_titles_are_valid_printable_ascii() {
        assert!(menu_title("Quick Match"));
        assert!(menu_title("Room_1.5-A"));
        for title in ["", " Space", "Line\nBreak", "A/B", "Café", "a\x7f"] {
            assert!(!menu_title(title), "accepted {title:?}");
        }
        assert!(!menu_title(&"A".repeat(25)));
    }
}
