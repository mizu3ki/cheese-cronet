#![cfg(feature = "chromium-net")]

use cheese_cronet::{Engine, quic::Session};
use std::{io, net::UdpSocket, sync::Arc, time::Duration};

#[test]
fn cancelling_handshakes_releases_adopted_sockets_while_cronet_is_running() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let _engine = Engine::start("localhost", 443, None, || {
                Err(io::ErrorKind::NotConnected.into())
            })
            .unwrap();
            let sink = UdpSocket::bind("127.0.0.1:0").unwrap();
            sink.set_nonblocking(true).unwrap();
            let peer = sink.local_addr().unwrap();
            let sink = tokio::net::UdpSocket::from_std(sink).unwrap();
            for _ in 0..12 {
                let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
                let local = socket.local_addr().unwrap();
                let verifier = Arc::new(|_: &[&[u8]]| false);
                let reference = Arc::downgrade(&verifier);
                let dial = tokio::spawn(async move {
                    Session::connect(socket, peer, "localhost", verifier).await
                });
                tokio::time::timeout(Duration::from_secs(5), async {
                    let mut packet = [0; 2048];
                    while sink.recv_from(&mut packet).await.unwrap().1 != local {}
                    dial.abort();
                    assert!(dial.await.is_err_and(|e| e.is_cancelled()));
                    while reference.upgrade().is_some() {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    UdpSocket::bind(local).unwrap();
                })
                .await
                .unwrap();
            }
        });
}
