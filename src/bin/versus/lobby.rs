use super::*;
use prismarine_netplay::{
    lobby::{Entry, Listing, RoomPlan, valid_name},
    rooms::{self, ConnectedRoom, Invite},
    trial::{read, send},
};
use prismarine_th19::{
    bridge::{LobbyAction, LobbyReply, ROUND_LIMIT},
    versus::Rules,
};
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

fn compatible_entries(entries: Vec<Entry>, manifest: &Manifest) -> Vec<Entry> {
    entries
        .into_iter()
        .filter(|entry| {
            menu_title(&entry.listing.name)
                && entry.listing.rules == Rules::default()
                && entry.listing.compatible(manifest)
        })
        .collect()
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
            Work::Join(entry) => self.join(entry)?,
            Work::Browse | Work::Queue => {
                let entries = tokio::select! {
                    biased;
                    _ = &mut stop => return Err(rooms::RoomError::Cancelled.into()),
                    result = rooms::browse(&self.url) => compatible_entries(result?, &self.manifest),
                };
                if matches!(work, Work::Browse) {
                    return Ok(Finished::Rooms(entries));
                }
                match entries.into_iter().next() {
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

pub(super) async fn serve(
    listener: TcpListener,
    token: u128,
    manifest: &Manifest,
    username: &str,
    adapter: [u8; 32],
    delay: Option<u8>,
    cancel: &mut oneshot::Receiver<()>,
    url: Option<String>,
) -> Result<(ConnectedRoom, Trial, Role)> {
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
            if hello != (3, token) {
                return Err("Wrong lobby token or protocol".into());
            }
            send(&mut stream, &hello).await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(stream)
        } => result?,
    };
    drop(listener);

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
                        return Ok((
                            ready.room.0.take().expect("prepared room"),
                            ready.trial,
                            ready.role,
                        ));
                    }
                    Ok(Ok(Finished::Rooms(found))) => {
                        state = LobbyReply::Rooms(
                            found
                                .iter()
                                .map(|entry| entry.listing.name.clone())
                                .collect(),
                        );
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
            _ if config.is_none() => state = LobbyReply::Failed,
            action => {
                let config = config.as_ref().expect("configured lobby");
                let work = match action {
                    LobbyAction::Browse => Some(Work::Browse),
                    LobbyAction::Host(title) if menu_title(&title) => Some(Work::Host(title)),
                    LobbyAction::Join(index) => entries.get(index).cloned().map(Work::Join),
                    LobbyAction::Queue => Some(Work::Queue),
                    _ => None,
                };
                if let Some(work) = work {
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
            result = send(&mut stream, &state) => result?,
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
        send(&mut stream, &(3u32, token)).await?;
        assert_eq!(read::<(u32, u128)>(&mut stream).await?, (3, token));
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
            assert_eq!(
                poll_until_not_waiting(&mut guest).await?,
                LobbyReply::Rooms(vec![title.into()])
            );
            let join = if queue {
                LobbyAction::Queue
            } else {
                LobbyAction::Join(0)
            };
            assert_eq!(request(&mut guest, join).await?, LobbyReply::Waiting);
            tokio::try_join!(
                poll_until_not_waiting(&mut host),
                poll_until_not_waiting(&mut guest)
            )
        };
        let exercise = async {
            let (
                (host_room, host_trial, host_role),
                (guest_room, guest_trial, guest_role),
                (host_reply, guest_reply),
            ) = tokio::try_join!(host, guest, adapters)?;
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
            for action in [
                LobbyAction::Browse,
                LobbyAction::Host("Offline Room".into()),
                LobbyAction::Join(0),
                LobbyAction::Queue,
            ] {
                assert_eq!(request(&mut stream, action).await?, LobbyReply::Failed);
                assert_eq!(request(&mut stream, LobbyAction::Poll).await?, LobbyReply::Failed);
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
