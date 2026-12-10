// SPDX-License-Identifier: MIT
// Copyright (c) 2026 iannitram
// Adapted from iannitram/totk-universal at 80148e16e60b5ca5d34ca87d3ef3360567490352,
// crates/core/tests/hub_discover.rs. See NOTICE for the MIT notice.
//! Integration tests for mDNS build-hub announcement and discovery record parsing (`_acnh-universal._tcp.local.`).
#![cfg(feature = "hub")]

use acnh_core::hub::{announce, discover, MemoryTransport, TcpTransport, Transport};
use acnh_core::recipe::Hub;
use std::io::{Read, Write};
use std::net::TcpListener;

fn exchange(t: &mut dyn Transport) {
    t.write_all(b"hub request").unwrap();
    t.flush().unwrap();
    let mut reply = [0; 8];
    t.read_exact(&mut reply).unwrap();
    assert_eq!(&reply, b"response");
}

fn respond(t: &mut dyn Transport) {
    let mut request = [0; 11];
    t.read_exact(&mut request).unwrap();
    assert_eq!(&request, b"hub request");
    t.write_all(b"response").unwrap();
}

#[test]
fn memory_pair_supports_hub_protocol_and_eof() {
    let (mut client, mut server) = MemoryTransport::pair();
    assert_eq!(client.read(&mut []).unwrap(), 0);
    client.write_all(b"").unwrap();
    let worker = std::thread::spawn(move || respond(&mut server));
    exchange(&mut client);
    worker.join().unwrap();
    assert_eq!(client.read(&mut [0]).unwrap(), 0);
    assert_eq!(
        client.write(b"closed").unwrap_err().kind(),
        std::io::ErrorKind::BrokenPipe
    );
}

#[test]
fn tcp_transport_checks_and_exchanges_on_loopback() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let worker = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut server = TcpTransport::from_stream(stream).unwrap();
        respond(&mut server);
    });
    let mut client = TcpTransport::connect(addr).unwrap();
    exchange(&mut client);
    worker.join().unwrap();
}

#[test]
fn tcp_refuses_public_peer() {
    for addr in ["8.8.8.8:1234", "[2001:4860:4860::8888]:1234"] {
        let error = TcpTransport::connect(addr.parse().unwrap()).unwrap_err();
        assert_eq!(error.code(), "hub");
        assert!(error.to_string().contains("outside the home network"));
    }
}

#[test]
fn memory_pair_preserves_bytes_across_write_boundaries() {
    let (mut writer, mut reader) = MemoryTransport::pair();
    writer.write_all(b"abc").unwrap();
    writer.write_all(b"defgh").unwrap();
    drop(writer);
    let mut first = [0; 2];
    reader.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"ab");
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).unwrap();
    assert_eq!(&rest, b"cdefgh");
}

#[test]
fn zero_wait_does_not_start_mdns() {
    assert!(discover(0).unwrap().is_empty());
}

// Only Linux CI may send multicast: macOS must never prompt for Local Network access.
#[cfg(target_os = "linux")]
#[test]
fn discovers_fake_hub_on_loopback() {
    use acnh_core::hub::{is_home_network, pair_device_in, pair_hub_in, PairingSession};
    use acnh_core::platform::{AppDirs, Os};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let instance = format!("hub-discover-{}", addr.port());
    let hostname = format!("{instance}.local.");
    let _announcement = announce(
        &instance,
        &hostname,
        Hub::StrixHalo,
        &[addr.ip()],
        addr.port(),
        None,
    )
    .unwrap();
    let found = discover(5000).unwrap();
    assert!(found.iter().all(|hub| is_home_network(hub.addr)));
    let endpoint = found
        .iter()
        .find(|hub| hub.hub == "strix-halo" && (hub.addr, hub.port) == (addr.ip(), addr.port()))
        .expect("the advertised loopback hub was not discovered");
    assert_eq!(endpoint.targets, [Os::Linux, Os::Android]);

    // The discovered endpoint is usable by the existing pairing protocol.
    let root = tempfile::tempdir().unwrap();
    let server_dirs = AppDirs {
        config: root.path().join("server"),
        data: root.path().join("server-data"),
    };
    let client_dirs = AppDirs {
        config: root.path().join("client"),
        data: root.path().join("client-data"),
    };
    let pairing = std::sync::Mutex::new(PairingSession::new());
    std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            let (stream, _) = listener.accept().unwrap();
            let mut transport = TcpTransport::from_stream(stream).unwrap();
            pair_hub_in(&mut transport, &pairing, "client", &server_dirs).unwrap()
        });
        scope.spawn(|| loop {
            // The hub's owner presses Codes match.
            let waiting = pairing.lock().unwrap().waiting();
            if let Some(waiting) = waiting {
                pairing.lock().unwrap().answer(waiting.id, true);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        });
        let mut transport = TcpTransport::connect((endpoint.addr, endpoint.port).into()).unwrap();
        let client = pair_device_in(&mut transport, "hub", &client_dirs, &mut |_| true).unwrap();
        assert!(
            server.join().unwrap().key_hex == client.key_hex,
            "paired keys differ"
        );
    });
}

#[test]
fn announcement_rejects_public_and_unspecified_addresses_before_starting_mdns() {
    for address in ["8.8.8.8", "2001:4860:4860::8888", "0.0.0.0", "::"] {
        let result = announce(
            "test",
            "test.local.",
            Hub::Mac,
            &[address.parse().unwrap()],
            1234,
            None,
        );
        assert!(matches!(result, Err(error) if error.code() == "hub"));
    }
    assert!(announce("test", "test.local.", Hub::Mac, &[], 1234, None).is_err());
    assert!(announce(
        "test",
        "test.local.",
        Hub::Mac,
        &["127.0.0.1".parse().unwrap()],
        0,
        None,
    )
    .is_err());
}
