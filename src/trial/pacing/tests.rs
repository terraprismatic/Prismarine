use super::*;
use futures_util::FutureExt;
use ggrs::{Message, NonBlockingSocket};
use prismarine_rollback::{Buttons, Tick};
use std::cell::Cell;
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

type Link = Arc<Mutex<[Vec<Message>; 2]>>;

struct Socket(Link, usize);

impl NonBlockingSocket<usize> for Socket {
    fn send_to(&mut self, packet: &Message, to: &usize) {
        self.0.lock().unwrap()[*to].push(packet.clone());
    }

    fn receive_all_messages(&mut self) -> Vec<(usize, Message)> {
        std::mem::take(&mut self.0.lock().unwrap()[self.1])
            .into_iter()
            .map(|packet| (1 - self.1, packet))
            .collect()
    }
}

#[tokio::test]
async fn pump_acks_game_input_during_one_fragmented_native_read() -> Result<()> {
    let link = Link::default();
    let mut host = Session::start(
        Timeline::default(),
        Seat::Host,
        1,
        0,
        Socket(link.clone(), 0),
    )?;
    let mut guest = Session::start(
        Timeline::default(),
        Seat::Guest,
        0,
        0,
        Socket(link.clone(), 1),
    )?;
    assert!((0..32).any(|_| {
        let host_ready = host.poll_synchronization().unwrap();
        let guest_ready = guest.poll_synchronization().unwrap();
        host_ready && guest_ready && link.lock().unwrap().iter().all(Vec::is_empty)
    }));

    let pump = InputPump {
        policy: Scheduler::Pump,
        ready: Arc::new(Notify::new()),
        delivery: None,
    };
    let (mut native, mut launcher) = duplex(16);
    let headers = Cell::new(0);
    native.write_all(&[2, 0, Buttons::SHOT as u8]).await?;
    let input = {
        let read = pump.during(&mut host, async {
            assert_eq!(launcher.read_u16_le().await?, 2);
            headers.set(headers.get() + 1);
            Ok(launcher.read_u16_le().await?)
        });
        tokio::pin!(read);
        assert!(read.as_mut().now_or_never().is_none());
        assert_eq!(headers.get(), 1);

        assert!(matches!(
            guest.tick(Buttons::new(Buttons::LEFT))?,
            Tick::Advanced { frame: 1, .. }
        ));
        pump.ready.notify_one();
        assert!(read.as_mut().now_or_never().is_none());
        assert_eq!(headers.get(), 1);
        assert!(link.lock().unwrap()[1].iter().any(|packet| {
            serde_json::to_value(packet).unwrap()["body"]["InputAck"]["ack_frame"].as_i64()
                == Some(1)
        }));

        // Finish this payload and leave a second framed message as a read-ahead sentinel.
        native.write_all(&[0, 1, 0, 0x7f]).await?;
        native.shutdown().await?;
        read.as_mut()
            .now_or_never()
            .expect("fragment completes read")?
    };
    assert_eq!(input, Buttons::SHOT);
    assert_eq!(headers.get(), 1);
    let mut sentinel = [0; 3];
    launcher.read_exact(&mut sentinel).await?;
    assert_eq!(sentinel, [1, 0, 0x7f]);
    assert_eq!(
        host.tick(Buttons::new(input))?,
        Tick::Advanced {
            frame: 1,
            confirmed: 0,
            rewound: 0,
        }
    );
    Ok(())
}
