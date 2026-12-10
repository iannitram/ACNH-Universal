//! Integration tests for serving and pulling prepared Android/desktop game trees over authenticated build-hub channels.
#![cfg(feature = "hub")]

use acnh_core::bundle;
use acnh_core::hub::{self, MemoryTransport, PairingSession, TcpTransport, CHUNK_SIZE};
use acnh_core::platform::{AppDirs, Os};
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

fn dirs(root: &Path, name: &str) -> AppDirs {
    AppDirs {
        config: root.join(name),
        data: root.join(format!("{name}-data")),
    }
}

// `a` is the hub (it records "client"), `b` the device (it records "hub"); both press
// Codes match.
fn pair(a: &AppDirs, b: &AppDirs) {
    let (mut x, mut y) = MemoryTransport::pair();
    let pairing = std::sync::Mutex::new(PairingSession::new());
    std::thread::scope(|s| {
        let thread = s.spawn(|| hub::pair_hub_in(&mut x, &pairing, "client", a).unwrap());
        s.spawn(|| loop {
            let waiting = pairing.lock().unwrap().waiting();
            if let Some(waiting) = waiting {
                pairing.lock().unwrap().answer(waiting.id, true);
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        });
        hub::pair_device_in(&mut y, "hub", b, &mut |_| true).unwrap();
        thread.join().unwrap();
    });
}

fn fixture(root: &Path) {
    fs::create_dir_all(root.join("fonts")).unwrap();
    fs::create_dir_all(root.join("mods/ptbr/romfs/Pack")).unwrap();
    for (path, data) in [
        ("libacnh_game.so", "synthetic library"),
        ("romfs.pak", "synthetic romfs"),
        ("spirv.pak", "synthetic shaders"),
        ("fonts/shared_0.ttf", "synthetic font"),
        ("mods/ptbr/romfs/Pack/test.pack", "synthetic mod"),
        ("mods/ptbr/romfs/secret.keys", "not sent"),
    ] {
        fs::write(root.join(path), data).unwrap();
    }
}

#[test]
fn paired_loopback_installs_only_prepared_files_and_preserves_client_data() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    let source = temp.path().join("source");
    fixture(&source);
    let packed = vec![0x65; CHUNK_SIZE + 17];
    fs::write(source.join("romfs.pak"), &packed).unwrap();
    let root = client.data_root();
    fs::create_dir_all(root.join("game")).unwrap();
    fs::write(root.join("game/old"), "old").unwrap();
    fs::write(root.join("config.ini"), "settings").unwrap();
    fs::write(root.join("save"), "island").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    std::thread::scope(|s| {
        let worker = s.spawn(|| {
            let (stream, _) = listener.accept().unwrap();
            hub::serve_prepared(
                &mut TcpTransport::from_stream(stream).unwrap(),
                &server,
                "client",
                Os::Android,
                &source,
            )
            .unwrap();
        });
        let mut transport = TcpTransport::connect(listener.local_addr().unwrap()).unwrap();
        hub::pull_prepared(&mut transport, &client, "hub", Os::Android, &root).unwrap();
        worker.join().unwrap();
    });
    let build = temp.path().join("player-update");
    fs::create_dir(&build).unwrap();
    fs::write(build.join("player"), b"synthetic player").unwrap();
    let bundle = bundle::manifest(&build, Os::Android, "3.0.2", "synthetic").unwrap();
    bundle::install(&bundle, &build, &client.install()).unwrap();

    assert_eq!(fs::read(root.join("game/romfs.pak")).unwrap(), packed);
    assert_eq!(
        fs::read(root.join("game/mods/ptbr/romfs/Pack/test.pack")).unwrap(),
        b"synthetic mod"
    );
    assert!(!root.join("game/mods/ptbr/romfs/secret.keys").exists());
    assert!(!root.join("game/old").exists());
    assert_eq!(fs::read(root.join("config.ini")).unwrap(), b"settings");
    assert_eq!(fs::read(root.join("save")).unwrap(), b"island");
}

#[test]
fn unremembered_peer_and_wrong_targets_send_nothing() {
    use std::io::Read;
    let temp = tempfile::tempdir().unwrap();
    let dirs = dirs(temp.path(), "server");
    let source = temp.path().join("source");
    fixture(&source);
    for (device, target) in [
        ("unknown", Os::Android),
        ("unknown", Os::Linux),
        ("unknown", Os::Ios),
    ] {
        let (mut server, mut client) = MemoryTransport::pair();
        assert!(hub::serve_prepared(&mut server, &dirs, device, target, &source).is_err());
        drop(server);
        let mut bytes = Vec::new();
        client.read_to_end(&mut bytes).unwrap();
        assert!(bytes.is_empty());
    }
}

#[test]
fn incomplete_source_cannot_replace_existing_game() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    let source = temp.path().join("source");
    fixture(&source);
    fs::remove_file(source.join("romfs.pak")).unwrap();
    let root = temp.path().join("private");
    fs::create_dir_all(root.join("game")).unwrap();
    fs::write(root.join("game/old"), "old").unwrap();
    let (mut a, mut b) = MemoryTransport::pair();
    std::thread::scope(|s| {
        let worker =
            s.spawn(move || hub::serve_prepared(&mut a, &server, "client", Os::Android, &source));
        assert!(hub::pull_prepared(&mut b, &client, "hub", Os::Android, &root).is_err());
        assert!(worker.join().unwrap().is_err());
    });
    assert_eq!(fs::read(root.join("game/old")).unwrap(), b"old");
}

#[test]
fn unknown_key_receives_only_challenge_and_no_prepared_bytes() {
    use acnh_core::hub::Transport;
    use std::io::{self, Read, Write};
    struct Counted {
        inner: MemoryTransport,
        written: usize,
    }
    impl Read for Counted {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.inner.read(b)
        }
    }
    impl Write for Counted {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            let n = self.inner.write(b)?;
            self.written += n;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }
    impl Transport for Counted {}
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let real_client = dirs(temp.path(), "real-client");
    pair(&server, &real_client);
    let other_server = dirs(temp.path(), "other-server");
    let attacker = dirs(temp.path(), "attacker");
    pair(&other_server, &attacker);
    let source = temp.path().join("source");
    fixture(&source);
    let root = temp.path().join("private");
    fs::create_dir(&root).unwrap();
    let (a, mut b) = MemoryTransport::pair();
    std::thread::scope(|s| {
        let worker = s.spawn(move || {
            let mut transport = Counted {
                inner: a,
                written: 0,
            };
            assert!(
                hub::serve_prepared(&mut transport, &server, "client", Os::Android, &source)
                    .is_err()
            );
            transport.written
        });
        assert!(hub::pull_prepared(&mut b, &attacker, "hub", Os::Android, &root).is_err());
        assert_eq!(worker.join().unwrap(), 40); // protocol marker and random challenge only
    });
    assert!(!root.join("game").exists());
}

fn app_fixture(root: &Path) {
    fixture(root);
    fs::create_dir_all(root.join("analysis")).unwrap();
    fs::create_dir_all(root.join("aoc/1")).unwrap();
    fs::write(root.join("analysis/main.bin"), "synthetic analysis").unwrap();
    fs::write(root.join("aoc/1/data"), "synthetic dlc").unwrap();
}

#[test]
fn paired_loopback_pull_prepared_app_installs_read_only_through_appgame_and_verifies() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    let source = temp.path().join("source");
    app_fixture(&source);
    let packed = vec![0x65; CHUNK_SIZE + 17];
    fs::write(source.join("romfs.pak"), &packed).unwrap();

    let private_dir = temp.path().join("files");
    fs::create_dir_all(private_dir.join("root")).unwrap();
    fs::write(private_dir.join("root/config.ini"), "settings").unwrap();
    fs::write(private_dir.join("root/save"), "island").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let installed = std::thread::scope(|s| {
        let worker = s.spawn(|| {
            let (stream, _) = listener.accept().unwrap();
            hub::serve_prepared(
                &mut TcpTransport::from_stream(stream).unwrap(),
                &server,
                "client",
                Os::Android,
                &source,
            )
            .unwrap();
        });
        let mut transport = TcpTransport::connect(listener.local_addr().unwrap()).unwrap();
        let out = hub::pull_prepared_app_with(
            &mut transport,
            &client,
            "hub",
            Os::Android,
            &private_dir,
            64 * 1024 * 1024,
            false,
        )
        .unwrap();
        worker.join().unwrap();
        out
    });

    assert_eq!(installed, private_dir.join("game"));
    for present in [
        "analysis/main.bin",
        "romfs.pak",
        "spirv.pak",
        "libacnh_game.so",
        "fonts/shared_0.ttf",
        "aoc/1/data",
    ] {
        let p = installed.join(present);
        assert!(p.is_file(), "expected {present} in <files>/game/");
        assert!(
            fs::metadata(&p).unwrap().permissions().readonly(),
            "expected {present} to be read-only"
        );
    }
    assert_eq!(fs::read(installed.join("romfs.pak")).unwrap(), packed);
    assert!(!installed.join("mods").exists());
    assert!(!private_dir.join("game.partial").exists());
    assert_eq!(
        fs::read(private_dir.join("root/config.ini")).unwrap(),
        b"settings"
    );
    assert_eq!(fs::read(private_dir.join("root/save")).unwrap(), b"island");
}

#[test]
fn pull_prepared_app_refuses_missing_analysis_or_low_free_space() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);

    let private_dir = temp.path().join("files");
    fs::create_dir_all(private_dir.join("game")).unwrap();
    fs::write(private_dir.join("game/old"), "keep").unwrap();

    // Missing analysis/main.bin fails appgame::install and leaves existing game/ intact.
    let incomplete = temp.path().join("incomplete");
    fixture(&incomplete);
    let (mut a, mut b) = MemoryTransport::pair();
    let server_ref = &server;
    std::thread::scope(|s| {
        let worker = s.spawn(move || {
            hub::serve_prepared(&mut a, server_ref, "client", Os::Android, &incomplete)
        });
        let err = hub::pull_prepared_app_with(
            &mut b,
            &client,
            "hub",
            Os::Android,
            &private_dir,
            64 * 1024 * 1024,
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("analysis/main.bin"));
        worker.join().unwrap().unwrap();
    });
    assert_eq!(fs::read(private_dir.join("game/old")).unwrap(), b"keep");

    // Complete source with insufficient free_bytes fails appgame::install and keeps old game/.
    let complete = temp.path().join("complete");
    app_fixture(&complete);
    let (mut a, mut b) = MemoryTransport::pair();
    std::thread::scope(|s| {
        let worker = s.spawn(move || {
            hub::serve_prepared(&mut a, server_ref, "client", Os::Android, &complete)
        });
        let err = hub::pull_prepared_app_with(
            &mut b,
            &client,
            "hub",
            Os::Android,
            &private_dir,
            4,
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("not enough free space"));
        worker.join().unwrap().unwrap();
    });
    assert_eq!(fs::read(private_dir.join("game/old")).unwrap(), b"keep");
}

fn desktop_fixture(root: &Path) {
    fs::create_dir_all(root.join("analysis")).unwrap();
    fs::create_dir_all(root.join("fonts")).unwrap();
    fs::create_dir_all(root.join("mods/ptbr/romfs/Pack")).unwrap();
    for (path, data) in [
        ("analysis/main.bin", "synthetic analysis"),
        ("romfs.pak", "synthetic romfs"),
        ("spirv.pak", "synthetic shaders"),
        ("libacnh_game.so", "not for a desktop"),
        ("fonts/shared_0.ttf", "synthetic font"),
        ("mods/ptbr/romfs/Pack/test.pack", "synthetic mod"),
        ("mods/ptbr/romfs/secret.keys", "not sent"),
    ] {
        fs::write(root.join(path), data).unwrap();
    }
}

fn serve_once(
    listener: &TcpListener,
    server: &AppDirs,
    target: Os,
    source: &Path,
) -> acnh_core::Result<()> {
    let (stream, _) = listener.accept().unwrap();
    hub::serve_prepared(
        &mut TcpTransport::from_stream(stream).unwrap(),
        server,
        "client",
        target,
        source,
    )
}

#[test]
fn paired_loopback_installs_the_desktop_game_beside_the_player_and_keeps_client_data() {
    for target in [Os::Linux, Os::Windows] {
        let temp = tempfile::tempdir().unwrap();
        let server = dirs(temp.path(), "server");
        let client = dirs(temp.path(), "client");
        pair(&server, &client);
        let source = temp.path().join("source");
        desktop_fixture(&source);
        let packed = vec![0x65; CHUNK_SIZE + 17];
        fs::write(source.join("romfs.pak"), &packed).unwrap();
        // The player is installed first, with the device's own data beside it.
        let install = client.install();
        fs::create_dir_all(install.join("game")).unwrap();
        fs::write(install.join("game/old"), "old").unwrap();
        fs::write(install.join("acnh"), "player").unwrap();
        fs::create_dir_all(client.data_root()).unwrap();
        fs::write(client.data_root().join("save"), "island").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        std::thread::scope(|s| {
            let worker = s.spawn(|| serve_once(&listener, &server, target, &source).unwrap());
            let mut transport = TcpTransport::connect(listener.local_addr().unwrap()).unwrap();
            let dest = hub::pull_prepared_desktop(
                &mut transport,
                &client,
                "hub",
                target,
                u64::MAX,
                &|| false,
            )
            .unwrap();
            assert_eq!(dest, install.join("game"));
            worker.join().unwrap();
        });
        let game = install.join("game");
        assert_eq!(fs::read(game.join("romfs.pak")).unwrap(), packed);
        assert!(game.join("analysis/main.bin").is_file());
        assert!(game.join("mods/ptbr/romfs/Pack/test.pack").is_file());
        // Never sent: the Android library, a key-like file, and nothing of the old tree stays.
        assert!(!game.join("libacnh_game.so").exists());
        assert!(!game.join("mods/ptbr/romfs/secret.keys").exists());
        assert!(!game.join("old").exists());
        assert_eq!(fs::read(install.join("acnh")).unwrap(), b"player");
        assert_eq!(
            fs::read(client.data_root().join("save")).unwrap(),
            b"island"
        );
        assert!(!client.data.join(".prepared-staging").exists());
        assert!(!client.data.join(".prepared-previous").exists());

        // A player update keeps the pulled game.
        let build = temp.path().join("player-update");
        fs::create_dir(&build).unwrap();
        fs::write(build.join("acnh"), b"new player").unwrap();
        let bundle = bundle::manifest(&build, target, "3.0.2", "synthetic").unwrap();
        bundle::install(&bundle, &build, &install).unwrap();
        assert_eq!(fs::read(install.join("acnh")).unwrap(), b"new player");
        assert!(install.join("game/analysis/main.bin").is_file());
    }
}

#[test]
fn desktop_pull_refuses_a_hub_with_no_analysis_and_keeps_the_old_game() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    let source = temp.path().join("source");
    desktop_fixture(&source);
    fs::remove_file(source.join("analysis/main.bin")).unwrap();
    let install = client.install();
    fs::create_dir_all(install.join("game")).unwrap();
    fs::write(install.join("game/old"), "old").unwrap();
    let (mut a, mut b) = MemoryTransport::pair();
    std::thread::scope(|s| {
        let worker =
            s.spawn(move || hub::serve_prepared(&mut a, &server, "client", Os::Linux, &source));
        assert!(
            hub::pull_prepared_desktop(&mut b, &client, "hub", Os::Linux, u64::MAX, &|| false)
                .is_err()
        );
        assert!(worker.join().unwrap().is_err());
    });
    assert_eq!(fs::read(install.join("game/old")).unwrap(), b"old");
}

#[test]
fn desktop_pull_needs_the_free_space_before_writing_and_only_desktop_targets() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    let source = temp.path().join("source");
    desktop_fixture(&source);
    fs::create_dir_all(client.install()).unwrap();
    let (mut a, mut b) = MemoryTransport::pair();
    std::thread::scope(|s| {
        let server = &server;
        let source = &source;
        let worker =
            s.spawn(move || hub::serve_prepared(&mut a, server, "client", Os::Linux, source));
        let error = hub::pull_prepared_desktop(&mut b, &client, "hub", Os::Linux, 10, &|| false)
            .unwrap_err();
        assert!(error.to_string().contains("free space"), "{error}");
        drop(b);
        let _ = worker.join().unwrap();
    });
    assert!(!client.install().join("game").exists());
    assert!(!client.data.join(".prepared-staging").exists());
    // Android has its own pull; the Apple targets have none.
    for target in [Os::Android, Os::Mac, Os::Ios] {
        let (_a, mut b) = MemoryTransport::pair();
        assert!(
            hub::pull_prepared_desktop(&mut b, &client, "hub", target, u64::MAX, &|| false)
                .is_err()
        );
    }
    // A hub never builds a manifest for the Apple targets either.
    for target in [Os::Mac, Os::Ios] {
        let (mut a, _b) = MemoryTransport::pair();
        assert!(hub::serve_prepared(&mut a, &server, "client", target, &source).is_err());
    }
}

#[test]
fn a_desktop_client_never_accepts_an_android_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    let source = temp.path().join("source");
    fixture(&source);
    fs::create_dir_all(client.install()).unwrap();
    // The channel is bound to the target, so a hub answering for Android fails the handshake
    // of a Linux client before any manifest is read.
    let (mut a, mut b) = MemoryTransport::pair();
    std::thread::scope(|s| {
        let server = &server;
        let source = &source;
        let worker =
            s.spawn(move || hub::serve_prepared(&mut a, server, "client", Os::Android, source));
        assert!(
            hub::pull_prepared_desktop(&mut b, &client, "hub", Os::Linux, u64::MAX, &|| false)
                .is_err()
        );
        drop(b);
        let _ = worker.join().unwrap();
    });
    assert!(!client.install().join("game").exists());
}

struct CountingTransport {
    inner: MemoryTransport,
    written: Arc<AtomicUsize>,
    limit: Option<usize>,
}

impl Read for CountingTransport {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buffer)
    }
}

impl Write for CountingTransport {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if let Some(limit) = self.limit {
            if self.written.load(Ordering::SeqCst) + buffer.len() > limit {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "cut"));
            }
        }
        let written = self.inner.write(buffer)?;
        self.written.fetch_add(written, Ordering::SeqCst);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl hub::Transport for CountingTransport {}

#[test]
fn desktop_pull_resumes_after_a_cut_and_skips_the_files_already_staged() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    let source = temp.path().join("source");
    desktop_fixture(&source);
    let analysis = vec![0x41; CHUNK_SIZE * 2 + 3];
    let romfs = vec![0x65; CHUNK_SIZE * 8 + 17];
    fs::write(source.join("analysis/main.bin"), &analysis).unwrap();
    fs::write(source.join("romfs.pak"), &romfs).unwrap();
    let total = (analysis.len()
        + romfs.len()
        + "synthetic shaders".len()
        + "synthetic font".len()
        + "synthetic mod".len()) as u64;
    fs::create_dir_all(client.install()).unwrap();

    let first_written = Arc::new(AtomicUsize::new(0));
    std::thread::scope(|s| {
        let (a, mut b) = MemoryTransport::pair();
        let mut a = CountingTransport {
            inner: a,
            written: Arc::clone(&first_written),
            limit: Some(400_000),
        };
        let server = &server;
        let source = &source;
        let worker =
            s.spawn(move || hub::serve_prepared(&mut a, server, "client", Os::Linux, source));
        let error =
            hub::pull_prepared_desktop(&mut b, &client, "hub", Os::Linux, u64::MAX, &|| false)
                .unwrap_err();
        assert!(!error.to_string().contains("cancelled"), "{error}");
        drop(b);
        let _ = worker.join().unwrap();
    });
    let stage = client.data.join(".prepared-staging");
    assert_eq!(fs::read(stage.join("analysis/main.bin")).unwrap(), analysis);
    assert!(stage.join("romfs.pak").is_file());

    let second_written = Arc::new(AtomicUsize::new(0));
    let dest = std::thread::scope(|s| {
        let (a, mut b) = MemoryTransport::pair();
        let mut a = CountingTransport {
            inner: a,
            written: Arc::clone(&second_written),
            limit: None,
        };
        let server = &server;
        let source = &source;
        let worker = s.spawn(move || {
            hub::serve_prepared(&mut a, server, "client", Os::Linux, source).unwrap()
        });
        let dest =
            hub::pull_prepared_desktop(&mut b, &client, "hub", Os::Linux, u64::MAX, &|| false)
                .unwrap();
        worker.join().unwrap();
        dest
    });
    assert_eq!(dest, client.install().join("game"));
    assert_eq!(fs::read(dest.join("analysis/main.bin")).unwrap(), analysis);
    assert_eq!(fs::read(dest.join("romfs.pak")).unwrap(), romfs);
    assert!(!client.data.join(".prepared-staging").exists());
    let second = second_written.load(Ordering::SeqCst) as u64;
    assert!(
        second < total,
        "the retry re-sent {second} bytes for a {total}-byte tree"
    );
}

#[test]
fn desktop_pull_redownloads_a_staged_file_with_the_wrong_hash() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    let source = temp.path().join("source");
    desktop_fixture(&source);
    fs::create_dir_all(client.install()).unwrap();
    let stage = client.data.join(".prepared-staging");
    for path in [
        "analysis/main.bin",
        "romfs.pak",
        "spirv.pak",
        "fonts/shared_0.ttf",
        "mods/ptbr/romfs/Pack/test.pack",
    ] {
        let destination = stage.join(path);
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::copy(source.join(path), &destination).unwrap();
    }
    let romfs = fs::read(source.join("romfs.pak")).unwrap();
    fs::write(stage.join("romfs.pak"), vec![0; romfs.len()]).unwrap();
    fs::write(stage.join("stray"), b"not in the manifest").unwrap();
    fs::create_dir_all(stage.join("stray-dir")).unwrap();

    std::thread::scope(|s| {
        let (mut a, mut b) = MemoryTransport::pair();
        let worker =
            s.spawn(move || hub::serve_prepared(&mut a, &server, "client", Os::Linux, &source));
        let dest =
            hub::pull_prepared_desktop(&mut b, &client, "hub", Os::Linux, u64::MAX, &|| false)
                .unwrap();
        worker.join().unwrap().unwrap();
        assert_eq!(dest, client.install().join("game"));
        assert_eq!(fs::read(dest.join("romfs.pak")).unwrap(), romfs);
    });
    assert!(!client.install().join("game/stray").exists());
    assert!(!client.data.join(".prepared-staging").exists());
}

#[test]
fn desktop_pull_cancel_keeps_the_old_game_and_the_stage() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    let source = temp.path().join("source");
    desktop_fixture(&source);
    fs::write(source.join("romfs.pak"), vec![0x65; CHUNK_SIZE * 4 + 17]).unwrap();
    let install = client.install();
    fs::create_dir_all(install.join("game")).unwrap();
    fs::write(install.join("game/old"), b"old").unwrap();
    std::thread::scope(|s| {
        let (mut a, mut b) = MemoryTransport::pair();
        let calls = AtomicUsize::new(0);
        let cancel = || calls.fetch_add(1, Ordering::SeqCst) >= 2;
        let worker =
            s.spawn(move || hub::serve_prepared(&mut a, &server, "client", Os::Linux, &source));
        let error =
            hub::pull_prepared_desktop(&mut b, &client, "hub", Os::Linux, u64::MAX, &cancel)
                .unwrap_err();
        assert!(error.to_string().contains("cancelled"), "{error}");
        drop(b);
        let _ = worker.join().unwrap();
    });
    assert_eq!(fs::read(install.join("game/old")).unwrap(), b"old");
    assert!(client.data.join(".prepared-staging").is_dir());
}

fn pull_desktop_counting(server: &AppDirs, client: &AppDirs, source: &Path) -> (PathBuf, usize) {
    let written = Arc::new(AtomicUsize::new(0));
    let dest = std::thread::scope(|s| {
        let (a, mut b) = MemoryTransport::pair();
        let mut a = CountingTransport {
            inner: a,
            written: Arc::clone(&written),
            limit: None,
        };
        let worker = s.spawn(move || {
            hub::serve_prepared(&mut a, server, "client", Os::Linux, source).unwrap();
        });
        let dest =
            hub::pull_prepared_desktop(&mut b, client, "hub", Os::Linux, u64::MAX, &|| false)
                .unwrap();
        worker.join().unwrap();
        dest
    });
    (dest, written.load(Ordering::SeqCst))
}

fn snapshot_tree(root: &Path, prefix: &str, out: &mut Vec<(String, Vec<u8>)>) {
    let dir = if prefix.is_empty() {
        root.to_path_buf()
    } else {
        root.join(prefix)
    };
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().into_string().unwrap();
        if name == ".prepared-index.json" {
            continue;
        }
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if entry.file_type().unwrap().is_dir() {
            snapshot_tree(root, &rel, out);
        } else {
            out.push((rel, fs::read(entry.path()).unwrap()));
        }
    }
}

#[test]
fn desktop_pull_skips_unchanged_installed_files_on_second_pull() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    let source = temp.path().join("source");
    desktop_fixture(&source);
    let romfs = vec![0x65; CHUNK_SIZE * 2 + 17];
    let analysis = vec![0x41; CHUNK_SIZE + 3];
    fs::write(source.join("romfs.pak"), &romfs).unwrap();
    fs::write(source.join("analysis/main.bin"), &analysis).unwrap();
    fs::create_dir_all(client.install()).unwrap();

    let (dest, first_written) = pull_desktop_counting(&server, &client, &source);
    assert!(first_written > CHUNK_SIZE * 3);
    let mut before = Vec::new();
    snapshot_tree(&dest, "", &mut before);

    let (dest2, second_written) = pull_desktop_counting(&server, &client, &source);
    assert_eq!(dest2, dest);
    assert!(
        second_written < 4096,
        "second pull should send no file bodies, sent {second_written} bytes"
    );
    let mut after = Vec::new();
    snapshot_tree(&dest2, "", &mut after);
    assert_eq!(after, before);
}

#[test]
fn desktop_pull_resends_only_the_changed_file() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    let source = temp.path().join("source");
    desktop_fixture(&source);
    let romfs = vec![0x65; CHUNK_SIZE * 2 + 17];
    let analysis = vec![0x41; CHUNK_SIZE + 3];
    fs::write(source.join("romfs.pak"), &romfs).unwrap();
    fs::write(source.join("analysis/main.bin"), &analysis).unwrap();
    fs::create_dir_all(client.install()).unwrap();

    let (_, _) = pull_desktop_counting(&server, &client, &source);
    let (_, baseline_written) = pull_desktop_counting(&server, &client, &source);

    fs::write(source.join("fonts/shared_0.ttf"), b"updated font").unwrap();
    let (dest, changed_written) = pull_desktop_counting(&server, &client, &source);
    assert!(changed_written > baseline_written);
    assert!(
        changed_written < baseline_written + 256,
        "expected only the 12-byte font change, sent {changed_written} vs baseline {baseline_written}"
    );
    assert_eq!(
        fs::read(dest.join("fonts/shared_0.ttf")).unwrap(),
        b"updated font"
    );
    assert_eq!(fs::read(dest.join("romfs.pak")).unwrap(), romfs);
    assert_eq!(fs::read(dest.join("analysis/main.bin")).unwrap(), analysis);
    assert_eq!(
        fs::read(dest.join("spirv.pak")).unwrap(),
        b"synthetic shaders"
    );
    assert_eq!(
        fs::read(dest.join("mods/ptbr/romfs/Pack/test.pack")).unwrap(),
        b"synthetic mod"
    );
}

#[test]
fn desktop_pull_rehashes_and_resends_same_size_file_with_stale_index() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    let source = temp.path().join("source");
    desktop_fixture(&source);
    let romfs = vec![0x65; CHUNK_SIZE * 2 + 17];
    fs::write(source.join("romfs.pak"), &romfs).unwrap();
    fs::create_dir_all(client.install()).unwrap();

    let (dest, _) = pull_desktop_counting(&server, &client, &source);
    let font_path = dest.join("fonts/shared_0.ttf");
    let tampered = b"tampered! font";
    assert_eq!(tampered.len(), "synthetic font".len());
    fs::write(&font_path, tampered).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&font_path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(12345))
        .unwrap();

    let (_, second_written) = pull_desktop_counting(&server, &client, &source);
    assert!(
        second_written < CHUNK_SIZE,
        "unchanged romfs.pak should not be re-sent, sent {second_written} bytes"
    );
    assert_eq!(fs::read(&font_path).unwrap(), b"synthetic font");
    assert_eq!(fs::read(dest.join("romfs.pak")).unwrap(), romfs);
}

#[test]
fn prepared_index_is_written_after_pull_and_never_served_by_hub() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    let source = temp.path().join("source");
    desktop_fixture(&source);
    fs::create_dir_all(client.install()).unwrap();

    let (dest, _) = pull_desktop_counting(&server, &client, &source);
    let index_path = dest.join(".prepared-index.json");
    assert!(index_path.is_file());
    let index: serde_json::Value = serde_json::from_slice(&fs::read(&index_path).unwrap()).unwrap();
    let files = index["files"].as_array().unwrap();
    assert_eq!(files.len(), 5);
    assert!(files
        .iter()
        .all(|entry| entry["path"].as_str() != Some(".prepared-index.json")));

    // A `.prepared-index.json` sitting inside a served folder must never enter a manifest.
    fs::write(source.join(".prepared-index.json"), b"do not serve").unwrap();
    fs::write(
        source.join("analysis/.prepared-index.json"),
        b"do not serve",
    )
    .unwrap();
    fs::write(
        source.join("mods/ptbr/romfs/.prepared-index.json"),
        b"do not serve",
    )
    .unwrap();

    let client2 = dirs(temp.path(), "client2");
    pair(&server, &client2);
    fs::create_dir_all(client2.install()).unwrap();
    let (dest2, _) = pull_desktop_counting(&server, &client2, &source);
    assert!(!dest2.join("analysis/.prepared-index.json").exists());
    assert!(!dest2.join("mods/ptbr/romfs/.prepared-index.json").exists());
    assert_ne!(
        fs::read(dest2.join(".prepared-index.json")).unwrap(),
        b"do not serve"
    );
}

fn pull_pair(
    server: &AppDirs,
    client: &AppDirs,
    source: &Path,
) -> (acnh_core::Result<()>, acnh_core::Result<PathBuf>) {
    std::thread::scope(|s| {
        let (mut a, mut b) = MemoryTransport::pair();
        let worker =
            s.spawn(move || hub::serve_prepared(&mut a, server, "client", Os::Linux, source));
        let client_res =
            hub::pull_prepared_desktop(&mut b, client, "hub", Os::Linux, u64::MAX, &|| false);
        let server_res = worker.join().unwrap();
        (server_res, client_res)
    })
}

#[cfg(unix)]
#[test]
fn linux_prepared_serves_valid_aoc_symlink_as_real_files() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    fs::create_dir_all(client.install()).unwrap();

    let source = temp.path().join("source");
    desktop_fixture(&source);
    let game = temp.path().join("game");
    fs::create_dir_all(game.join("aoc/1000/Sub")).unwrap();
    fs::write(game.join("aoc/1000/data"), b"dlc data").unwrap();
    fs::write(game.join("aoc/1000/Sub/extra"), b"dlc extra").unwrap();
    fs::write(
        source.join("game_source.txt"),
        format!("{}\n", game.display()),
    )
    .unwrap();
    fs::create_dir_all(source.join("aoc")).unwrap();
    std::os::unix::fs::symlink(game.join("aoc/1000"), source.join("aoc/1000")).unwrap();

    let (server_res, client_res) = pull_pair(&server, &client, &source);
    server_res.unwrap();
    let dest = client_res.unwrap();
    assert!(!fs::symlink_metadata(dest.join("aoc/1000"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read(dest.join("aoc/1000/data")).unwrap(), b"dlc data");
    assert_eq!(
        fs::read(dest.join("aoc/1000/Sub/extra")).unwrap(),
        b"dlc extra"
    );
}

#[cfg(unix)]
#[test]
fn linux_prepared_refuses_aoc_symlink_outside_game_source() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    fs::create_dir_all(client.install()).unwrap();

    let source = temp.path().join("source");
    desktop_fixture(&source);
    let game = temp.path().join("game");
    let outside = temp.path().join("outside");
    fs::create_dir_all(game.join("aoc")).unwrap();
    fs::create_dir_all(outside.join("aoc/1000")).unwrap();
    fs::write(outside.join("aoc/1000/data"), b"nope").unwrap();
    fs::write(
        source.join("game_source.txt"),
        format!("{}\n", game.display()),
    )
    .unwrap();
    fs::create_dir_all(source.join("aoc")).unwrap();
    std::os::unix::fs::symlink(outside.join("aoc/1000"), source.join("aoc/1000")).unwrap();

    let (server_res, client_res) = pull_pair(&server, &client, &source);
    assert!(server_res.is_err());
    let err = client_res.unwrap_err().to_string();
    assert!(
        err.contains("the hub refused the prepared set: prepared path is a symlink"),
        "unexpected error: {err}"
    );
}

#[cfg(unix)]
#[test]
fn linux_prepared_refuses_symlink_inside_followed_aoc_dir() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    fs::create_dir_all(client.install()).unwrap();

    let source = temp.path().join("source");
    desktop_fixture(&source);
    let game = temp.path().join("game");
    let elsewhere = temp.path().join("elsewhere");
    fs::create_dir_all(game.join("aoc/1000")).unwrap();
    fs::write(&elsewhere, b"secret").unwrap();
    std::os::unix::fs::symlink(&elsewhere, game.join("aoc/1000/x")).unwrap();
    fs::write(
        source.join("game_source.txt"),
        format!("{}\n", game.display()),
    )
    .unwrap();
    fs::create_dir_all(source.join("aoc")).unwrap();
    std::os::unix::fs::symlink(game.join("aoc/1000"), source.join("aoc/1000")).unwrap();

    let (server_res, client_res) = pull_pair(&server, &client, &source);
    assert!(server_res.is_err());
    let err = client_res.unwrap_err().to_string();
    assert!(
        err.contains("the hub refused the prepared set: prepared path is a symlink"),
        "unexpected error: {err}"
    );
}

#[cfg(unix)]
#[test]
fn linux_prepared_refuses_aoc_symlink_without_game_source() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    fs::create_dir_all(client.install()).unwrap();

    let source = temp.path().join("source");
    desktop_fixture(&source);
    let game = temp.path().join("game");
    fs::create_dir_all(game.join("aoc/1000")).unwrap();
    fs::write(game.join("aoc/1000/data"), b"dlc data").unwrap();
    fs::create_dir_all(source.join("aoc")).unwrap();
    std::os::unix::fs::symlink(game.join("aoc/1000"), source.join("aoc/1000")).unwrap();

    let (server_res, client_res) = pull_pair(&server, &client, &source);
    assert!(server_res.is_err());
    let err = client_res.unwrap_err().to_string();
    assert!(
        err.contains("the hub refused the prepared set: prepared path is a symlink"),
        "unexpected error: {err}"
    );
}

#[cfg(unix)]
#[test]
fn linux_prepared_refuses_aoc_file_symlink() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    fs::create_dir_all(client.install()).unwrap();

    let source = temp.path().join("source");
    desktop_fixture(&source);
    let game = temp.path().join("game");
    fs::create_dir_all(game.join("aoc")).unwrap();
    fs::write(game.join("aoc/1000.bin"), b"dlc file").unwrap();
    fs::write(
        source.join("game_source.txt"),
        format!("{}\n", game.display()),
    )
    .unwrap();
    fs::create_dir_all(source.join("aoc")).unwrap();
    std::os::unix::fs::symlink(game.join("aoc/1000.bin"), source.join("aoc/1000")).unwrap();

    let (server_res, client_res) = pull_pair(&server, &client, &source);
    assert!(server_res.is_err());
    let err = client_res.unwrap_err().to_string();
    assert!(
        err.contains("the hub refused the prepared set: prepared path is a symlink"),
        "unexpected error: {err}"
    );
}

#[cfg(unix)]
#[test]
fn linux_prepared_refuses_aoc_symlink_to_aoc_root() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    fs::create_dir_all(client.install()).unwrap();

    let source = temp.path().join("source");
    desktop_fixture(&source);
    let game = temp.path().join("game");
    fs::create_dir_all(game.join("aoc/1000")).unwrap();
    fs::write(game.join("aoc/1000/data"), b"dlc data").unwrap();
    fs::write(
        source.join("game_source.txt"),
        format!("{}\n", game.display()),
    )
    .unwrap();
    fs::create_dir_all(source.join("aoc")).unwrap();
    std::os::unix::fs::symlink(game.join("aoc"), source.join("aoc/1000")).unwrap();

    let (server_res, client_res) = pull_pair(&server, &client, &source);
    assert!(server_res.is_err());
    let err = client_res.unwrap_err().to_string();
    assert!(
        err.contains("the hub refused the prepared set: prepared path is a symlink"),
        "unexpected error: {err}"
    );
}

#[cfg(unix)]
#[test]
fn linux_prepared_serves_aoc_link_when_game_aoc_is_itself_a_link() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    fs::create_dir_all(client.install()).unwrap();

    let source = temp.path().join("source");
    desktop_fixture(&source);
    // The game folder's aoc is a link to a folder elsewhere; build links into the real one.
    let game = temp.path().join("game");
    let dlc_store = temp.path().join("dlc-store");
    fs::create_dir_all(dlc_store.join("1000")).unwrap();
    fs::write(dlc_store.join("1000/data"), b"dlc data").unwrap();
    fs::create_dir_all(&game).unwrap();
    std::os::unix::fs::symlink(&dlc_store, game.join("aoc")).unwrap();
    fs::write(
        source.join("game_source.txt"),
        format!("{}\n", game.display()),
    )
    .unwrap();
    fs::create_dir_all(source.join("aoc")).unwrap();
    std::os::unix::fs::symlink(game.join("aoc/1000"), source.join("aoc/1000")).unwrap();

    let (server_res, client_res) = pull_pair(&server, &client, &source);
    server_res.unwrap();
    let dest = client_res.unwrap();
    assert_eq!(fs::read(dest.join("aoc/1000/data")).unwrap(), b"dlc data");
}

#[cfg(unix)]
#[test]
fn linux_prepared_refuses_aoc_link_that_escapes_through_dotdot() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    fs::create_dir_all(client.install()).unwrap();

    let source = temp.path().join("source");
    desktop_fixture(&source);
    let game = temp.path().join("game");
    fs::create_dir_all(game.join("aoc/1000")).unwrap();
    fs::create_dir_all(game.join("exefs")).unwrap();
    fs::write(game.join("exefs/main"), b"not dlc").unwrap();
    fs::write(
        source.join("game_source.txt"),
        format!("{}\n", game.display()),
    )
    .unwrap();
    fs::create_dir_all(source.join("aoc")).unwrap();
    // Spelled under <game>/aoc, but resolves to <game>/exefs.
    std::os::unix::fs::symlink(game.join("aoc/1000/../../exefs"), source.join("aoc/1000")).unwrap();

    let (server_res, client_res) = pull_pair(&server, &client, &source);
    assert!(server_res.is_err());
    let err = client_res.unwrap_err().to_string();
    assert!(
        err.contains("the hub refused the prepared set: prepared path is a symlink"),
        "unexpected error: {err}"
    );
}

#[test]
fn prepared_refusal_reason_reaches_the_client() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    fs::create_dir_all(client.install()).unwrap();

    // A set without its required analysis is refused before the manifest.
    let source = temp.path().join("source");
    desktop_fixture(&source);
    fs::remove_file(source.join("analysis/main.bin")).unwrap();

    let (server_res, client_res) = pull_pair(&server, &client, &source);
    assert_eq!(
        server_res.unwrap_err().to_string(),
        "Build hub: prepared data is incomplete"
    );
    assert_eq!(
        client_res.unwrap_err().to_string(),
        "Build hub: the hub refused the prepared set: prepared data is incomplete"
    );
}

// On Windows, `build` links `aoc/<n>` with a directory junction (platform::link_dir).
#[cfg(windows)]
#[test]
fn windows_prepared_serves_valid_aoc_junction_and_refuses_one_outside_the_game() {
    let temp = tempfile::tempdir().unwrap();
    let server = dirs(temp.path(), "server");
    let client = dirs(temp.path(), "client");
    pair(&server, &client);
    fs::create_dir_all(client.install()).unwrap();

    let source = temp.path().join("source");
    desktop_fixture(&source);
    let game = temp.path().join("game");
    fs::create_dir_all(game.join("aoc/1000/Sub")).unwrap();
    fs::write(game.join("aoc/1000/data"), b"dlc data").unwrap();
    fs::write(game.join("aoc/1000/Sub/extra"), b"dlc extra").unwrap();
    fs::write(
        source.join("game_source.txt"),
        format!("{}\n", game.display()),
    )
    .unwrap();
    fs::create_dir_all(source.join("aoc")).unwrap();
    acnh_core::platform::link_dir(&game.join("aoc/1000"), &source.join("aoc/1000")).unwrap();

    let (server_res, client_res) = pull_pair(&server, &client, &source);
    server_res.unwrap();
    let dest = client_res.unwrap();
    assert!(!acnh_core::platform::is_dir_link(&dest.join("aoc/1000")));
    assert_eq!(fs::read(dest.join("aoc/1000/data")).unwrap(), b"dlc data");
    assert_eq!(
        fs::read(dest.join("aoc/1000/Sub/extra")).unwrap(),
        b"dlc extra"
    );

    // A junction to a folder outside <game>/aoc is refused, and the client says why.
    let outside = temp.path().join("outside");
    fs::create_dir_all(outside.join("1000")).unwrap();
    fs::write(outside.join("1000/data"), b"nope").unwrap();
    acnh_core::platform::link_dir(&outside.join("1000"), &source.join("aoc/1000")).unwrap();
    let (server_res, client_res) = pull_pair(&server, &client, &source);
    assert!(server_res.is_err());
    let err = client_res.unwrap_err().to_string();
    assert!(
        err.contains("the hub refused the prepared set: prepared path is a symlink"),
        "unexpected error: {err}"
    );
}
