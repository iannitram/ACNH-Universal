#![cfg(feature = "hub")]
//! A build is published, served by a running hub, paired by comparing digits and pulled
//! again after an interruption. Synthetic files only.

use acnh_core::bundle;
use acnh_core::hub::{self, HostConfig, HubHost, RequestRecord};
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::recipe::Hub;
use acnh_core::{artwork, prepare, steam};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Folders(PathBuf);

impl Folders {
    fn new() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/hub-publish-tests")
            .join(format!(
                "{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn dirs(&self, name: &str) -> AppDirs {
        AppDirs::new(&Vars {
            home: self.0.clone(),
            data: self.path(&format!("{name}/data")),
            config: self.path(&format!("{name}/config")),
        })
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// A made-up player: an executable, a library folder and the device-owned entries a build never carries.
fn install_folder(folders: &Folders, name: &str, big: usize, marker: u8) -> PathBuf {
    let root = folders.path(name);
    fs::create_dir_all(root.join("lib")).unwrap();
    fs::create_dir_all(root.join("root")).unwrap();
    fs::create_dir_all(root.join("logs")).unwrap();
    fs::write(root.join("player"), vec![marker; 1000]).unwrap();
    fs::write(root.join("lib/big.bin"), vec![marker; big]).unwrap();
    fs::write(root.join("root/save.sav"), b"a save").unwrap();
    fs::write(root.join("logs/run.log"), b"a log").unwrap();
    root
}

fn host(folders: &Folders, builds: &Path) -> HubHost {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    HubHost::start(
        folders.dirs("hub"),
        vec![listener],
        HostConfig {
            name: "hub".into(),
            role: Hub::Mac,
            builds: builds.into(),
            prepared: None,
            pair: true,
            announce: false,
            on_request: None,
        },
    )
    .unwrap()
}

/// One pairing attempt at `addr`: the device presses Codes match, the hub's owner answers
/// `owner_accepts`. Returns the device's result and the digits both screens showed.
fn pair(
    host: &HubHost,
    addr: SocketAddr,
    client: &AppDirs,
    device: &str,
    target: Os,
    owner_accepts: bool,
) -> (acnh_core::Result<hub::Peer>, String) {
    thread::scope(|s| {
        let owner = s.spawn(|| {
            let waiting = host
                .wait_for_pairing(Duration::from_secs(10))
                .expect("no device waited on the hub");
            assert_eq!(waiting.device, device);
            assert!(host.answer_pairing(waiting.id, owner_accepts));
            waiting.digits
        });
        let mut shown = String::new();
        let result = hub::pair_hub(addr, client, device, "hub", target, &mut |digits| {
            shown = digits.to_owned();
            true
        });
        assert_eq!(owner.join().unwrap(), shown, "the two screens differ");
        (result, shown)
    })
}

fn wait_for_records(records: &Arc<Mutex<Vec<String>>>, count: usize) -> Vec<String> {
    let start = Instant::now();
    loop {
        let lines = records.lock().unwrap().clone();
        if lines.len() >= count {
            return lines;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn publishing_writes_bundle_text_beside_files_without_device_owned_entries() {
    let folders = Folders::new();
    let install = install_folder(&folders, "install", 10, 1);
    let builds = folders.path("builds");
    let b = hub::publish_build(&builds, &install, Os::Linux, "3.0.2", "abc").unwrap();
    let dir = builds.join(&b.build_id);
    let text = fs::read_to_string(dir.join("bundle.txt")).unwrap();
    assert_eq!(bundle::from_text(&text).unwrap(), b);
    assert_eq!(fs::read(dir.join("lib/big.bin")).unwrap(), vec![1; 10]);
    assert!(!dir.join("root").exists() && !dir.join("logs").exists());
    assert_eq!(b.files.len(), 2);
    // Publishing the same build again changes nothing.
    let again = hub::publish_build(&builds, &install, Os::Linux, "3.0.2", "abc").unwrap();
    assert_eq!(again, b);
    assert_eq!(fs::read_dir(&builds).unwrap().count(), 1);
}

#[test]
fn publishing_carries_the_desktop_fan_mods_beside_the_player() {
    let folders = Folders::new();
    let install = install_folder(&folders, "install", 10, 1);
    fs::create_dir_all(install.join("mods/speedfix60/romfs")).unwrap();
    fs::write(
        install.join("mods/bundle.txt"),
        b"version\nspeedfix60/romfs/a.bin\n",
    )
    .unwrap();
    fs::write(
        install.join("mods/speedfix60/romfs/a.bin"),
        b"speedfix data",
    )
    .unwrap();
    let builds = folders.path("builds");
    let b = hub::publish_build(&builds, &install, Os::Linux, "3.0.2", "abc").unwrap();
    let dir = builds.join(&b.build_id);
    assert!(b
        .files
        .iter()
        .any(|file| file.path == "mods/speedfix60/romfs/a.bin"));
    assert_eq!(
        fs::read(dir.join("mods/speedfix60/romfs/a.bin")).unwrap(),
        b"speedfix data"
    );
    assert_eq!(
        bundle::from_text(&fs::read_to_string(dir.join("bundle.txt")).unwrap()).unwrap(),
        b
    );
}

// A 1x1 PNG: the launcher's picture, made up.
const PICTURE: [u8; 70] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xe0, 0xaa, 0x38, 0xf1,
    0x1f, 0x00, 0x04, 0x24, 0x02, 0x4a, 0x36, 0x33, 0xa1, 0x38, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

// The mods a desktop build carries (`tools/bundle_mods.sh`'s layout), made up.
const MODS: [(&str, &[u8]); 3] = [
    (
        "mods/bundle.txt",
        b"synthetic\nptbr/romfs/Pack/test.pack\nspeedfix60/romfs/param.bcsv\n",
    ),
    ("mods/ptbr/romfs/Pack/test.pack", b"synthetic translation"),
    ("mods/speedfix60/romfs/param.bcsv", b"synthetic speedfix"),
];

// The prepared game a desktop hub serves beside the build (`<prepared>/<target>/`), made up.
// Returns the folder the hub is given.
fn prepared_source(folders: &Folders, target: Os) -> PathBuf {
    let root = folders.path("prepared");
    let source = root.join(target.key());
    fs::create_dir_all(source.join("analysis")).unwrap();
    fs::create_dir_all(source.join("fonts")).unwrap();
    for (path, data) in [
        ("analysis/main.bin", "synthetic analysis"),
        ("romfs.pak", "synthetic romfs"),
        ("spirv.pak", "synthetic shaders"),
        ("fonts/shared_0.ttf", "synthetic font"),
    ] {
        fs::write(source.join(path), data).unwrap();
    }
    root
}

/// #668: `hub publish` then `hub pull --with-prepared`, as the command line does them. The
/// build a desktop hub made carries its bundled mods and the launcher's picture, so the pulled
/// device has `<install>/mods/` (60 fps) and steam-add finds the shortcut's artwork.
#[test]
fn a_pulled_desktop_install_has_the_bundled_mods_and_the_launcher_assets() {
    for target in [Os::Linux, Os::Windows] {
        let folders = Folders::new();
        let install = install_folder(&folders, "install", 10, 1);
        for (path, data) in MODS {
            fs::create_dir_all(install.join(path).parent().unwrap()).unwrap();
            fs::write(install.join(path), data).unwrap();
        }
        // The local build copies the launcher's assets beside the player.
        let assets = folders.path("assets");
        fs::create_dir_all(&assets).unwrap();
        fs::write(assets.join("acnhrecomp.png"), PICTURE).unwrap();
        fs::write(assets.join("acnhrecomp.ico"), b"synthetic icon").unwrap();
        let warnings = prepare::install_launcher_assets(&assets, &install, target).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");

        let builds = folders.path("builds");
        let published = hub::publish_build(&builds, &install, target, "3.0.2", "abc").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = HubHost::start(
            folders.dirs("hub"),
            vec![listener],
            HostConfig {
                name: "hub".into(),
                // The hub that builds this target: Strix Halo for Linux, the desktop for Windows.
                role: acnh_core::recipe::hub_for(target),
                builds: builds.clone(),
                prepared: Some(prepared_source(&folders, target)),
                pair: true,
                announce: false,
                on_request: None,
            },
        )
        .unwrap();
        let client = folders.dirs("client");
        pair(&host, host.address(), &client, "handheld", target, true)
            .0
            .unwrap();
        let staged = hub::resume_dir(&client).unwrap();
        let pulled =
            hub::pull_hub(host.address(), &client, "handheld", "hub", target, &staged).unwrap();
        assert_eq!(pulled, published);
        bundle::install(&pulled, &staged, &client.install()).unwrap();
        hub::pull_hub_prepared_desktop(
            host.address(),
            &client,
            "handheld",
            "hub",
            target,
            u64::MAX,
            &|| false,
        )
        .unwrap();
        host.stop();

        let pulled_install = client.install();
        for (path, data) in MODS {
            assert_eq!(fs::read(pulled_install.join(path)).unwrap(), data, "{path}");
        }
        assert!(pulled_install.join("game/analysis/main.bin").is_file());
        assert_eq!(
            fs::read(pulled_install.join("acnhrecomp.png")).unwrap(),
            PICTURE
        );
        assert_eq!(
            pulled_install.join("acnhrecomp.ico").is_file(),
            target == Os::Windows
        );

        // steam-add on the pulled device: its launcher has no assets of its own, so the
        // artwork is made from the install's picture. Without it there is none.
        let bare = folders.path("bare-launcher");
        fs::create_dir_all(&bare).unwrap();
        let picture = steam::launcher_picture_for(&bare, &pulled_install);
        assert_eq!(picture, pulled_install.join("acnhrecomp.png"));
        let images = artwork::build(None, &picture).unwrap();
        assert_eq!(images.len(), artwork::ALL.len());
        let nothing = steam::launcher_picture_for(&bare, &folders.path("install-without"));
        assert!(artwork::build(None, &nothing).is_err());
    }
}

#[test]
fn publishing_refuses_game_data_and_leaves_nothing_behind() {
    let folders = Folders::new();
    let install = install_folder(&folders, "install", 10, 1);
    fs::write(install.join("data.pak"), b"x").unwrap();
    let builds = folders.path("builds");
    assert!(hub::publish_build(&builds, &install, Os::Linux, "3.0.2", "abc").is_err());
    assert!(!builds.exists() || fs::read_dir(&builds).unwrap().next().is_none());
}

#[test]
fn only_the_newest_builds_of_a_target_are_kept() {
    let folders = Folders::new();
    let builds = folders.path("builds");
    let mut names = Vec::new();
    for marker in 1..=3 {
        let install = install_folder(&folders, &format!("install{marker}"), 10, marker);
        let b = hub::publish_build(&builds, &install, Os::Linux, "3.0.2", "abc").unwrap();
        names.push(b.build_id);
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!builds.join(&names[0]).exists());
    assert!(builds.join(&names[1]).exists() && builds.join(&names[2]).exists());
}

#[test]
fn a_hub_shows_the_waiting_device_pairs_it_on_codes_match_and_serves_the_published_build() {
    let folders = Folders::new();
    let install = install_folder(&folders, "install", 200_000, 7);
    let builds = folders.path("builds");
    let published = hub::publish_build(&builds, &install, Os::Mac, "3.0.2", "abc").unwrap();
    let host = host(&folders, &builds);
    assert!(host.status().pairing);
    assert_eq!(host.status().waiting, None);

    let client = folders.dirs("client");
    // Not mine on the hub does not pair, and Codes match still does after it.
    let (refused, digits) = pair(&host, host.address(), &client, "phone", Os::Mac, false);
    assert_eq!(
        refused.unwrap_err(),
        acnh_core::Error::Hub(hub::MISMATCH.into())
    );
    assert_eq!(digits.len(), 6);
    assert!(digits.bytes().all(|b| b.is_ascii_digit()));
    assert!(hub::read_peers(&client).unwrap().is_empty());
    pair(&host, host.address(), &client, "phone", Os::Mac, true)
        .0
        .unwrap();
    assert_eq!(hub::read_peers(&client).unwrap()[0].device, "hub");
    assert_eq!(host.status().waiting, None);

    assert_eq!(
        hub::read_peers(&folders.dirs("hub")).unwrap()[0].device,
        "phone"
    );

    let staged = hub::resume_dir(&client).unwrap();
    let pulled = hub::pull_hub(host.address(), &client, "phone", "hub", Os::Mac, &staged).unwrap();
    assert_eq!(pulled, published);
    let target = folders.path("target");
    bundle::install(&pulled, &staged, &target).unwrap();
    assert_eq!(
        fs::read(target.join("lib/big.bin")).unwrap(),
        vec![7; 200_000]
    );
    assert!(!staged.exists());
    host.stop();
}

#[test]
fn a_hub_reports_each_request_as_one_line_without_the_pairing_digits() {
    let folders = Folders::new();
    let install = install_folder(&folders, "install", 200_000, 7);
    let builds = folders.path("builds");
    let published = hub::publish_build(&builds, &install, Os::Mac, "3.0.2", "abc").unwrap();
    let records = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let records = Arc::clone(&records);
        move |record: &RequestRecord| records.lock().unwrap().push(record.to_string())
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = HubHost::start(
        folders.dirs("hub"),
        vec![listener],
        HostConfig {
            name: "hub".into(),
            role: Hub::Mac,
            builds,
            prepared: None,
            pair: true,
            announce: false,
            on_request: Some(Arc::new(sink)),
        },
    )
    .unwrap();
    let client = folders.dirs("client");
    let (refused, wrong) = pair(&host, host.address(), &client, "phone", Os::Mac, false);
    assert!(refused.is_err());
    let (paired, code) = pair(&host, host.address(), &client, "phone", Os::Mac, true);
    paired.unwrap();
    let staged = hub::resume_dir(&client).unwrap();
    let pulled = hub::pull_hub(host.address(), &client, "phone", "hub", Os::Mac, &staged).unwrap();
    assert_eq!(pulled, published);

    let lines = wait_for_records(&records, 3);
    assert!(
        lines.iter().any(|line| line.contains("failed")
            && line.contains("unpaired")
            && line.contains(" pair ")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains(": ok") && line.contains("phone") && line.contains("pair")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains(": ok") && line.contains("phone") && line.contains("bundle")),
        "{lines:?}"
    );
    for line in &lines {
        assert!(!line.contains(&code), "pairing digits leaked: {line}");
        assert!(!line.contains(&wrong), "pairing digits leaked: {line}");
    }
    host.stop();
}

#[test]
fn a_hub_serves_a_pairing_on_the_second_listener_just_like_the_first() {
    let folders = Folders::new();
    let install = install_folder(&folders, "install", 100_000, 4);
    let builds = folders.path("builds");
    let published = hub::publish_build(&builds, &install, Os::Mac, "3.0.2", "abc").unwrap();
    let lan = TcpListener::bind("127.0.0.1:0").unwrap();
    let tailnet = TcpListener::bind("127.0.0.1:0").unwrap();
    let tailnet_address = tailnet.local_addr().unwrap();
    let host = HubHost::start(
        folders.dirs("hub"),
        vec![lan, tailnet],
        HostConfig {
            name: "hub".into(),
            role: Hub::Mac,
            builds: builds.clone(),
            prepared: None,
            pair: true,
            announce: false,
            on_request: None,
        },
    )
    .unwrap();
    assert_eq!(host.addresses().len(), 2);
    assert_eq!(host.address(), host.addresses()[0]);
    assert_eq!(host.addresses()[1], tailnet_address);

    // Both listeners serve the same hub: pair on the second, then pull on the first.
    let client = folders.dirs("client");
    pair(&host, tailnet_address, &client, "phone", Os::Mac, true)
        .0
        .unwrap();
    assert_eq!(hub::read_peers(&client).unwrap()[0].device, "hub");
    let staged = hub::resume_dir(&client).unwrap();
    let pulled = hub::pull_hub(host.address(), &client, "phone", "hub", Os::Mac, &staged).unwrap();
    assert_eq!(pulled, published);
    host.stop();
}

#[test]
fn a_hub_refuses_a_listener_off_the_home_network() {
    let folders = Folders::new();
    let builds = folders.path("builds");
    // Wildcard bind: its local address is unspecified, which is never a home address.
    if let Ok(listener) = TcpListener::bind("0.0.0.0:0") {
        let result = HubHost::start(
            folders.dirs("hub"),
            vec![listener],
            HostConfig {
                name: "hub".into(),
                role: Hub::Mac,
                builds,
                prepared: None,
                pair: true,
                announce: false,
                on_request: None,
            },
        );
        assert!(matches!(result, Err(error) if error.code() == "hub"));
    }
}

// Forwards a connection to `to`, cutting what comes back after `limit` bytes.
fn cutting_proxy(to: std::net::SocketAddr, limit: usize) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        let Ok((mut client, _)) = listener.accept() else {
            return;
        };
        let mut server = TcpStream::connect(to).unwrap();
        let (mut client_in, mut server_in) =
            (client.try_clone().unwrap(), server.try_clone().unwrap());
        thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(n) = client_in.read(&mut buffer) {
                if n == 0 || server_in.write_all(&buffer[..n]).is_err() {
                    break;
                }
            }
        });
        let mut buffer = [0; 4096];
        let mut sent = 0;
        while sent < limit {
            match server.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let n = n.min(limit - sent);
                    if client.write_all(&buffer[..n]).is_err() {
                        break;
                    }
                    sent += n;
                }
            }
        }
        let _ = client.shutdown(std::net::Shutdown::Both);
        let _ = server.shutdown(std::net::Shutdown::Both);
    });
    address
}

fn chunk_files(staged: &Path) -> usize {
    let cache = staged.join(".hub-transfer");
    fs::read_dir(cache)
        .map(|dirs| {
            dirs.flatten()
                .map(|d| fs::read_dir(d.path()).map(|f| f.count()).unwrap_or(0))
                .sum()
        })
        .unwrap_or(0)
}

#[test]
fn an_interrupted_pull_continues_from_the_chunks_it_has() {
    let folders = Folders::new();
    let install = install_folder(&folders, "install", 3_000_000, 9);
    let builds = folders.path("builds");
    let published = hub::publish_build(&builds, &install, Os::Mac, "3.0.2", "abc").unwrap();
    let host = host(&folders, &builds);
    let client = folders.dirs("client");
    pair(&host, host.address(), &client, "phone", Os::Mac, true)
        .0
        .unwrap();

    let staged = hub::resume_dir(&client).unwrap();
    let cut = cutting_proxy(host.address(), 1_200_000);
    assert!(hub::pull_hub(cut, &client, "phone", "hub", Os::Mac, &staged).is_err());
    let kept = chunk_files(&staged);
    assert!(kept > 5, "chunks kept: {kept}");

    // A leftover of another build never reaches the install.
    fs::write(staged.join("stale.bin"), b"old build").unwrap();
    let served_before = host.status().served;
    let staged_again = hub::resume_dir(&client).unwrap();
    assert_eq!(staged_again, staged);
    let pulled = hub::pull_hub(host.address(), &client, "phone", "hub", Os::Mac, &staged).unwrap();
    assert_eq!(pulled, published);
    assert_eq!(host.status().served, served_before + 1);
    let target = folders.path("target");
    bundle::install(&pulled, &staged, &target).unwrap();
    assert!(!target.join("stale.bin").exists());
    assert_eq!(
        fs::read(target.join("lib/big.bin")).unwrap().len(),
        3_000_000
    );
}

#[test]
fn a_hub_without_pairing_armed_tells_the_device_so() {
    let folders = Folders::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = HubHost::start(
        folders.dirs("hub"),
        vec![listener],
        HostConfig {
            name: "hub".into(),
            role: Hub::Mac,
            builds: folders.path("builds"),
            prepared: None,
            pair: false,
            announce: false,
            on_request: None,
        },
    )
    .unwrap();
    assert!(!host.status().pairing);
    let client = folders.dirs("client");
    let result = hub::pair_hub(
        host.address(),
        &client,
        "phone",
        "hub",
        Os::Mac,
        &mut |_| panic!("no digits are shown when pairing is off"),
    );
    assert_eq!(
        result.unwrap_err(),
        acnh_core::Error::Hub(hub::CLOSED.into())
    );
    host.stop();
}

#[test]
fn a_pull_never_brings_the_hubs_logs_or_replaces_the_devices() {
    let folders = Folders::new();
    let install = install_folder(&folders, "install", 1000, 3);
    for (name, text) in [
        ("nx.log", "the hub's log"),
        ("nx.log.prev", "the hub's older log"),
        ("nx-20261202-210604-1234.log", "the hub's run"),
    ] {
        fs::write(install.join(name), text).unwrap();
    }
    let builds = folders.path("builds");
    let published = hub::publish_build(&builds, &install, Os::Linux, "3.0.3", "abc").unwrap();
    let paths: Vec<_> = published.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["lib/big.bin", "player"]);
    let served = builds.join(&published.build_id);
    assert!(!served.join("nx.log").exists() && !served.join("nx.log.prev").exists());

    let host = host(&folders, &builds);
    let client = folders.dirs("client");
    pair(&host, host.address(), &client, "handheld", Os::Linux, true)
        .0
        .unwrap();
    let target = client.install();
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("nx.log"), "the handheld's log").unwrap();
    fs::write(target.join("player"), "an older player").unwrap();
    let staged = hub::resume_dir(&client).unwrap();
    let pulled = hub::pull_hub(
        host.address(),
        &client,
        "handheld",
        "hub",
        Os::Linux,
        &staged,
    )
    .unwrap();
    assert_eq!(pulled, published);
    bundle::install(&pulled, &staged, &target).unwrap();
    assert_eq!(fs::read(target.join("player")).unwrap(), vec![3; 1000]);
    assert_eq!(
        fs::read_to_string(target.join("nx.log")).unwrap(),
        "the handheld's log"
    );
    assert!(!target.join("nx.log.prev").exists());
    assert!(!target.join("nx-20261202-210604-1234.log").exists());
    host.stop();
}
