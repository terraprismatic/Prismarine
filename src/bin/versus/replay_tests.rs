use super::*;

fn check(frame: usize) -> WorldCheck {
    WorldCheck {
        digest: [frame as u8; 32],
        inputs: [(frame % 8) as u32, (frame % 4) as u32],
        ..WorldCheck::default()
    }
}

fn tape() -> Tape {
    Tape {
        session: 42,
        ordinal: 1,
        recorded_ms: 1_735_732_800_000,
        opponent: "Opponent".into(),
        picks: Pick::DEFAULTS,
        prior_ids: None,
        rounds: (0..2)
            .map(|round| Round {
                seed: [1 + round, 2, 3, 4],
                initial: [round as u8; 32],
                inputs: (0..61).map(|n| check(n).inputs.map(|m| m as u8)).collect(),
                checks: (0..61)
                    .collect::<Vec<_>>()
                    .chunks(60)
                    .map(|chunk| {
                        let mut hash = Sha256::new();
                        for &n in chunk {
                            hash.update(check(n).digest);
                        }
                        hash.finalize().into()
                    })
                    .collect(),
                winner: 0,
                victory: (0..VICTORY_TICKS)
                    .map(|n| if n < 30 { 64 } else { 128 })
                    .collect(),
            })
            .collect(),
    }
}

fn path(dir: &Path, tape: &Tape) -> PathBuf {
    dir.join(format!("{:016x}-{:03}.pmr", tape.session, tape.ordinal))
}

#[test]
fn portable_round_trip_never_overwrites() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let portable = tempfile::tempdir()?;
    let mut original = tape();
    assert!(original.save(dir.path())?);
    let source = path(dir.path(), &original);
    let bytes = fs::read(&source)?;
    let moved = portable.path().join("renamed.pmr");
    fs::rename(&source, &moved)?;
    let (loaded, id) = Tape::load(&moved)?;
    let encode = |t: &Tape| bincode::DefaultOptions::new().serialize(t);
    assert_eq!(encode(&loaded)?, encode(&original)?);
    assert_eq!(id, u64::from_le_bytes(bytes[8..16].try_into()?));
    fs::copy(&moved, &source)?;
    original.opponent = "Changed".into();
    assert!(!original.save(dir.path())?);
    assert_eq!(fs::read(&source)?, bytes);
    let mut corrupt = bytes;
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(&source, &corrupt)?;
    assert!(Tape::load(&source).is_err());
    assert!(!original.save(dir.path())?);
    assert_eq!(fs::read(&source)?, corrupt);
    Ok(())
}

#[tokio::test]
async fn library_dates_order_ids_and_stale_selection() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut t = tape();
    assert!(t.save(dir.path())?);
    t.session += 1;
    t.recorded_ms += 86_400_000;
    assert!(t.save(dir.path())?);
    t.ordinal = 2;
    t.prior_ids = Some([12, 34]);
    assert!(t.save(dir.path())?);
    fs::write(dir.path().join("broken.pmr"), b"not a tape")?;
    let mut library = Library::default();
    let rows = library.scan(dir.path())?;
    assert_eq!(rows.len(), 3);
    let listed: Vec<_> = library
        .0
        .iter()
        .map(|(_, p)| Tape::load(p).unwrap().0)
        .map(|t| (t.recorded_ms, t.ordinal))
        .collect();
    assert_eq!(
        listed,
        vec![
            (t.recorded_ms, 2),
            (t.recorded_ms, 1),
            (t.recorded_ms - 86_400_000, 1)
        ]
    );
    for row in &rows {
        let bytes = row.date.as_bytes();
        assert_eq!(bytes.len(), 10);
        assert_eq!((bytes[2], bytes[5]), (b'/', b'/'));
        assert!(
            bytes
                .iter()
                .enumerate()
                .all(|(i, c)| i == 2 || i == 5 || c.is_ascii_digit())
        );
        assert_eq!(
            library.open(row.id).await?.tape.summary(row.id)?.opponent,
            row.opponent
        );
    }
    assert_ne!(rows[0].id, rows[1].id);
    assert!(date(u64::MAX).is_err());

    let selected = library.0[0].1.clone();
    fs::copy(&library.0[1].1, &selected)?;
    let error = library.open(rows[0].id).await.err().unwrap().to_string();
    assert!(error.contains("Replay changed"), "{error}");
    fs::write(&selected, b"damaged")?;
    assert!(library.open(rows[0].id).await.is_err());
    fs::remove_file(&selected)?;
    assert!(library.open(rows[0].id).await.is_err());
    library.scan(&dir.path().join("missing"))?;
    assert!(library.open(rows[1].id).await.is_err());
    Ok(())
}

async fn playback(fault: &str) -> Result<Outcome> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let expected = tape();
    let playback = Playback {
        listener,
        token: 123,
        tape: tape(),
    };
    let statuses = std::cell::RefCell::new(Vec::new());
    let client = async {
        let mut stream = TcpStream::connect(address).await?;
        stream.set_nodelay(true)?;
        send(&mut stream, &(3u32, 123u128)).await?;
        assert_eq!(read::<(u32, u128)>(&mut stream).await?, (3, 123));
        send(&mut stream, &Request::Selected(expected.picks)).await?;
        assert_eq!(read::<[Pick; 2]>(&mut stream).await?, expected.picks);
        assert_eq!(
            read::<Option<[u32; 2]>>(&mut stream).await?,
            expected.prior_ids
        );
        for round in &expected.rounds {
            send(&mut stream, &Request::Seed([0; 4])).await?;
            assert_eq!(read::<[u32; 4]>(&mut stream).await?, round.seed);
            send(
                &mut stream,
                &Request::Ready(WorldCheck {
                    digest: round.initial,
                    ..WorldCheck::default()
                }),
            )
            .await?;
            assert_eq!(read::<[u8; 32]>(&mut stream).await?, round.initial);
            for frame in 0..=round.inputs.len() {
                let hashes = if frame >= 2 {
                    let mut world = check(frame - 2);
                    if fault == "digest" && frame == 2 {
                        world.digest[0] ^= 1;
                    }
                    vec![world]
                } else {
                    Vec::new()
                };
                send(
                    &mut stream,
                    &Request::Frame {
                        frame,
                        input: 0,
                        hashes,
                    },
                )
                .await?;
                assert_eq!(
                    read::<[u8; 2]>(&mut stream).await?,
                    round.inputs.get(frame).copied().unwrap_or([0; 2])
                );
            }
            send(
                &mut stream,
                &Request::End {
                    winner: Some(if fault == "result" { 1 } else { round.winner }),
                    hashes: vec![check(round.inputs.len() - 1)],
                },
            )
            .await?;
            assert_eq!(read::<usize>(&mut stream).await?, round.inputs.len());
            for (tick, mask) in round.victory.iter().enumerate() {
                send(&mut stream, &Request::Victory(tick as u8, 0)).await?;
                assert_eq!(read::<u8>(&mut stream).await?, *mask);
            }
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };
    let (server, client) = timeout(Duration::from_secs(10), async {
        tokio::join!(playback.run(|s| statuses.borrow_mut().push(s)), client)
    })
    .await?;
    if server.is_ok() {
        client?;
        assert_eq!(statuses.borrow().len(), 2);
        assert!(statuses.borrow()[1].ends_with("Round 2/2"));
    }
    server
}

#[tokio::test]
async fn playback_checks_both_rounds_victory_results_and_digests() -> Result<()> {
    let outcome = playback("ok").await?;
    assert_eq!((outcome.compared, outcome.mismatches), (122, 0));
    for (fault, message) in [
        ("result", "Replay outcome differs"),
        ("digest", "Replay state differs"),
    ] {
        let error = playback(fault).await.err().unwrap().to_string();
        assert!(
            error.contains("round 1") && error.contains(message),
            "{error}"
        );
    }
    Ok(())
}
