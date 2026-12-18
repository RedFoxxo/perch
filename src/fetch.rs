//! The desktop programs perch drives: computer-use-linux on Linux and open-computer-use
//! on Windows and macOS. perch names one version of each and downloads it from its GitHub release
//! the first time it is needed, into perch's data folder. Every file is checked against
//! the SHA-256 written here before it is used.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// The version perch is measured against; `DEVELOPMENT.md` says how to move to a new one.
pub const COMPUTER_USE_LINUX: &str = "0.7.72";
pub const OPEN_COMPUTER_USE: &str = "1.3.0";

/// A release file: its name there and its SHA-256.
type Asset = (&'static str, &'static str);

/// computer-use-linux's program, its COSMIC helper and its tray indicator.
#[cfg(target_arch = "aarch64")]
const LINUX_ASSETS: [Asset; 3] = [
    (
        "computer-use-linux-aarch64-unknown-linux-gnu",
        "f12341cd7811597e80a63235a236552b2c9d641b937d38bd2ee3a1e0fb33d32a",
    ),
    (
        "computer-use-linux-cosmic-aarch64-unknown-linux-gnu",
        "7b0b7d38287555c8874d59ec33a5748e79c70a2c3c3ab0a3aa2c82f956933635",
    ),
    (
        "computer-use-linux-indicator-aarch64-unknown-linux-gnu",
        "ac22d72d39f4ec14a6bd8f39543fce2bd2493c20be74e86189c582b01718da8a",
    ),
];
#[cfg(not(target_arch = "aarch64"))]
const LINUX_ASSETS: [Asset; 3] = [
    (
        "computer-use-linux-x86_64-unknown-linux-gnu",
        "282074f6f81ca77d4bc19516503a33d31baf269699e1703faa5f667163591b94",
    ),
    (
        "computer-use-linux-cosmic-x86_64-unknown-linux-gnu",
        "24fd7874a4274066a065ea61a3bf3851cbefc68f7128ec48362748b073e2be04",
    ),
    (
        "computer-use-linux-indicator-x86_64-unknown-linux-gnu",
        "2336dbcd4c1e0d33988e83104b6578285fe5e409bd4252b5aa8aef09fdd260c8",
    ),
];

/// open-computer-use publishes one npm package file with the programs for every system inside.
const OPEN_COMPUTER_USE_PACKAGE: Asset = (
    "opensymph-open-computer-use-1.3.0.tgz",
    "e800b756424118c9afc9d18950a91a12e954831fbecb6ea2ac060967d325dc1c",
);

/// A download that receives nothing for this long is stalled.
const IDLE: Duration = Duration::from_secs(30);
/// The biggest file perch downloads is open-computer-use's package (about 9 MB); more than this is not it.
const MAX_DOWNLOAD: u64 = 64 * 1024 * 1024;

/// Where perch keeps the programs: `PERCH_HOME`, else the user's data folder.
pub fn data_dir() -> Result<PathBuf, String> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = var("PERCH_HOME") {
        return Ok(dir);
    }
    let found = if cfg!(windows) {
        var("LOCALAPPDATA").map(|d| d.join("perch"))
    } else {
        var("XDG_DATA_HOME")
            .or_else(|| var("HOME").map(|h| h.join(".local").join("share")))
            .map(|d| d.join("perch"))
    };
    found.ok_or_else(|| {
        "perch cannot find your data folder: set PERCH_HOME to a folder it can write.".into()
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Downloads `url` and checks it against `sha256`.
async fn download(url: &str, sha256: &str) -> Result<Vec<u8>, String> {
    download_within(url, sha256, MAX_DOWNLOAD, IDLE).await
}

/// `download` with its limits: at most `max` bytes, and no pause longer than `idle`.
async fn download_within(
    url: &str,
    sha256: &str,
    max: u64,
    idle: Duration,
) -> Result<Vec<u8>, String> {
    let failed = |why: String| format!("could not download {url}: {why}");
    let too_big = || {
        failed(format!(
            "the file is larger than {} MB",
            max / (1024 * 1024)
        ))
    };
    let client = reqwest::Client::builder()
        .connect_timeout(idle)
        .user_agent(concat!("perch/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| failed(e.to_string()))?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| failed(e.to_string()))?;
    if !response.status().is_success() {
        return Err(failed(format!("HTTP {}", response.status().as_u16())));
    }
    if response.content_length().is_some_and(|length| length > max) {
        return Err(too_big());
    }
    let mut body = Vec::new();
    loop {
        match tokio::time::timeout(idle, response.chunk()).await {
            Err(_) => return Err(failed(format!("no data for {} s", idle.as_secs_f64()))),
            Ok(Err(e)) => return Err(failed(e.to_string())),
            Ok(Ok(None)) => break,
            Ok(Ok(Some(chunk))) => {
                if (body.len() + chunk.len()) as u64 > max {
                    return Err(too_big());
                }
                body.extend_from_slice(&chunk);
            }
        }
    }
    let actual = hex(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &body).as_ref());
    if actual != sha256 {
        return Err(format!(
            "{url} is not the file perch expects (SHA-256 {actual}, expected {sha256}); nothing was installed."
        ));
    }
    Ok(body)
}

/// Writes next to the destination, then renames over it, so a perch starting at the
/// same time never runs a half-written program.
fn place(bytes: &[u8], destination: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("could not write {}: {e}", destination.display());
    let staging = destination.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&staging, bytes).map_err(failed)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755))
            .map_err(failed)?;
    }
    std::fs::rename(&staging, destination).map_err(|e| {
        let _ = std::fs::remove_file(&staging);
        failed(e)
    })
}

/// The folder of one version of a desktop program, created if need be. perch runs what is in it,
/// so on Unix the data folder and this one must be the user's own and not writable by others.
fn folder(name: &str, version: &str) -> Result<PathBuf, String> {
    let data = data_dir()?;
    let dir = data.join(format!("{name}-{version}"));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    #[cfg(unix)]
    for private in [&data, &dir] {
        keep_private(private)?;
    }
    Ok(dir)
}

/// Refuses a folder that belongs to someone else (they could plant a program there), and
/// takes write access away from group and world on one that is the user's own.
#[cfg(unix)]
fn keep_private(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let failed = |e: std::io::Error| format!("could not check {}: {e}", dir.display());
    let meta = std::fs::metadata(dir).map_err(failed)?;
    // A file made here belongs to the user running perch, whatever the folder says.
    let probe = dir.join(format!(".owner-check-{}", std::process::id()));
    std::fs::write(&probe, b"").map_err(failed)?;
    let mine = std::fs::metadata(&probe).map(|m| m.uid());
    let _ = std::fs::remove_file(&probe);
    if mine.map_err(failed)? != meta.uid() {
        return Err(format!(
            "{} belongs to another user: perch would run programs from it. Set PERCH_HOME to a folder of your own.",
            dir.display()
        ));
    }
    if meta.mode() & 0o022 != 0 {
        let closed = meta.mode() & 0o7755;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(closed)).map_err(failed)?;
    }
    Ok(())
}

/// Programs already checked by this process: the check reads every byte, once is enough.
static VERIFIED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Whether the file at `path` is the one pinned as `sha256`. perch runs what is in its folder,
/// and a file there may have been replaced since the download that checked it.
fn is_pinned(path: &Path, sha256: &str) -> bool {
    if VERIFIED.lock().unwrap().iter().any(|p| p == path) {
        return true;
    }
    let matches = std::fs::read(path).is_ok_and(|bytes| {
        hex(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &bytes).as_ref()) == sha256
    });
    if matches {
        VERIFIED.lock().unwrap().push(path.to_path_buf());
    }
    matches
}

/// Removes the folders of other versions of `name` from `data`, after a download of `keep` worked.
fn prune_old_versions(data: &Path, name: &str, keep: &str) {
    let Ok(entries) = std::fs::read_dir(data) else {
        return;
    };
    for entry in entries.flatten() {
        let file = entry.file_name();
        let Some(version) = file
            .to_str()
            .and_then(|f| f.strip_prefix(name))
            .and_then(|f| f.strip_prefix('-'))
        else {
            continue;
        };
        let is_version =
            !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        if is_version && version != keep && entry.path().is_dir() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// `prune_old_versions` in perch's own data folder.
fn prune(name: &str, keep: &str) {
    if let Ok(data) = data_dir() {
        prune_old_versions(&data, name, keep);
    }
}

pub struct LinuxPrograms {
    pub main: PathBuf,
    pub cosmic_helper: PathBuf,
    pub indicator: PathBuf,
}

/// Whether computer-use-linux is here already, so asking it something downloads nothing.
pub fn has_computer_use_linux() -> bool {
    data_dir().is_ok_and(|dir| {
        dir.join(format!("computer-use-linux-{COMPUTER_USE_LINUX}"))
            .join("computer-use-linux")
            .exists()
    })
}

/// computer-use-linux, downloaded on first use.
pub async fn computer_use_linux() -> Result<LinuxPrograms, String> {
    if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
        return Err(format!(
            "computer-use-linux has no program for {} processors.",
            std::env::consts::ARCH
        ));
    }
    let dir = folder("computer-use-linux", COMPUTER_USE_LINUX)?;
    let programs = LinuxPrograms {
        main: dir.join("computer-use-linux"),
        cosmic_helper: dir.join("computer-use-linux-cosmic"),
        indicator: dir.join("computer-use-linux-indicator"),
    };
    let files = [&programs.main, &programs.cosmic_helper, &programs.indicator];
    if files
        .iter()
        .zip([0, 1, 2])
        .all(|(file, index)| file.exists() && is_pinned(file, LINUX_ASSETS[index].1))
    {
        return Ok(programs);
    }
    eprintln!(
        "perch: downloading computer-use-linux {COMPUTER_USE_LINUX} to {} (19 MB, once)",
        dir.display()
    );
    let base = format!(
        "https://github.com/agent-sh/computer-use-linux/releases/download/v{COMPUTER_USE_LINUX}"
    );
    // The main program goes last: once it exists, the helpers it is pointed at exist too.
    let places = [&programs.cosmic_helper, &programs.indicator, &programs.main];
    for (index, destination) in [1, 2, 0].into_iter().zip(places) {
        let (name, sha256) = LINUX_ASSETS[index];
        place(
            &download(&format!("{base}/{name}"), sha256).await?,
            destination,
        )?;
        // Just checked: this process need not read it again.
        VERIFIED.lock().unwrap().push(destination.clone());
    }
    prune("computer-use-linux", COMPUTER_USE_LINUX);
    eprintln!("perch: computer-use-linux {COMPUTER_USE_LINUX} is ready");
    Ok(programs)
}

/// The one program perch needs out of open-computer-use's package file.
fn unpack(package: &[u8], member: &str) -> Result<Vec<u8>, String> {
    let failed = |e: std::io::Error| format!("could not unpack open-computer-use's package: {e}");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(package));
    for entry in archive.entries().map_err(failed)? {
        let mut entry = entry.map_err(failed)?;
        if entry.path().map_err(failed)?.to_str() == Some(member) {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).map_err(failed)?;
            return Ok(bytes);
        }
    }
    Err(format!("open-computer-use's package has no {member}."))
}

/// open-computer-use's package file, checked.
async fn open_computer_use_package() -> Result<Vec<u8>, String> {
    let (name, sha256) = OPEN_COMPUTER_USE_PACKAGE;
    let url = format!(
        "https://github.com/opensymph/open-computer-use/releases/download/v{OPEN_COMPUTER_USE}/{name}"
    );
    download(&url, sha256).await
}

/// Where open-computer-use's macOS app is in its package file.
const MACOS_APP: &str = "package/dist/Open Computer Use.app/";

/// Every file of the folder `prefix` in a package file, with its path below `prefix` and
/// its mode; links and other kinds are refused, so nothing lands outside the folder.
fn unpack_folder(package: &[u8], prefix: &str) -> Result<Vec<(PathBuf, u32, Vec<u8>)>, String> {
    let failed = |e: std::io::Error| format!("could not unpack open-computer-use's package: {e}");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(package));
    let mut files = Vec::new();
    for entry in archive.entries().map_err(failed)? {
        let mut entry = entry.map_err(failed)?;
        let path = entry.path().map_err(failed)?.into_owned();
        let Some(inner) = path.to_str().and_then(|p| p.strip_prefix(prefix)) else {
            continue;
        };
        let inner = PathBuf::from(inner);
        let plain = inner
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)));
        if entry.header().entry_type().is_dir() {
            continue;
        }
        if !plain || !entry.header().entry_type().is_file() {
            return Err(format!(
                "open-computer-use's package has an unexpected entry {}.",
                path.display()
            ));
        }
        let mode = entry.header().mode().map_err(failed)?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes).map_err(failed)?;
        files.push((inner, mode, bytes));
    }
    if files.is_empty() {
        return Err(format!("open-computer-use's package has no {prefix}."));
    }
    Ok(files)
}

/// Writes a folder next to `destination`, then renames it over, so a perch starting at the
/// same time never runs a half-written app.
fn place_folder(files: &[(PathBuf, u32, Vec<u8>)], destination: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("could not write {}: {e}", destination.display());
    let mut staging = destination.as_os_str().to_owned();
    staging.push(format!(".tmp-{}", std::process::id()));
    let staging = PathBuf::from(staging);
    let _ = std::fs::remove_dir_all(&staging);
    let written = (|| {
        for (inner, mode, bytes) in files {
            let file = staging.join(inner);
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&file, bytes)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode & 0o755))?;
            }
            #[cfg(not(unix))]
            let _ = mode;
        }
        let _ = std::fs::remove_dir_all(destination);
        std::fs::rename(&staging, destination)
    })();
    written.map_err(|e| {
        let _ = std::fs::remove_dir_all(&staging);
        failed(e)
    })
}

/// open-computer-use's macOS app, and its program inside, when it is downloaded.
fn macos_app() -> Result<(PathBuf, PathBuf), String> {
    let app = data_dir()?
        .join(format!("open-computer-use-{OPEN_COMPUTER_USE}"))
        .join("Open Computer Use.app");
    let program = app.join("Contents/MacOS/OpenComputerUse");
    Ok((app, program))
}

pub fn has_open_computer_use_app() -> bool {
    macos_app().is_ok_and(|(_, program)| program.exists())
}

/// open-computer-use's macOS app, downloaded on first use; the program inside it. It stays a
/// whole, signed app: macOS grants its permissions to the app, not to perch.
pub async fn open_computer_use_app() -> Result<PathBuf, String> {
    let (app, program) = macos_app()?;
    if program.exists() {
        return Ok(program);
    }
    folder("open-computer-use", OPEN_COMPUTER_USE)?;
    eprintln!(
        "perch: downloading open-computer-use {OPEN_COMPUTER_USE} to {} (9 MB, once)",
        app.display()
    );
    let package = open_computer_use_package().await?;
    place_folder(&unpack_folder(&package, MACOS_APP)?, &app)?;
    prune("open-computer-use", OPEN_COMPUTER_USE);
    eprintln!("perch: open-computer-use {OPEN_COMPUTER_USE} is ready");
    Ok(program)
}

/// open-computer-use's Windows program, downloaded on first use.
pub async fn open_computer_use() -> Result<PathBuf, String> {
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    };
    let exe = folder("open-computer-use", OPEN_COMPUTER_USE)?.join("open-computer-use.exe");
    if exe.exists() {
        return Ok(exe);
    }
    eprintln!(
        "perch: downloading open-computer-use {OPEN_COMPUTER_USE} to {} (9 MB, once)",
        exe.display()
    );
    let package = open_computer_use_package().await?;
    place(
        &unpack(
            &package,
            &format!("package/dist/windows/{arch}/open-computer-use.exe"),
        )?,
        &exe,
    )?;
    prune("open-computer-use", OPEN_COMPUTER_USE);
    eprintln!("perch: open-computer-use {OPEN_COMPUTER_USE} is ready");
    Ok(exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_one_member_out_of_a_package_file() {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (path, body) in [
            ("package/LICENSE", b"MIT".as_slice()),
            ("package/dist/windows/amd64/open-computer-use.exe", b"MZ"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_cksum();
            builder.append_data(&mut header, path, body).unwrap();
        }
        let package = builder.into_inner().unwrap().finish().unwrap();
        assert_eq!(
            unpack(&package, "package/dist/windows/amd64/open-computer-use.exe").unwrap(),
            b"MZ"
        );
        assert_eq!(
            unpack(&package, "package/dist/windows/arm64/open-computer-use.exe").unwrap_err(),
            "open-computer-use's package has no package/dist/windows/arm64/open-computer-use.exe."
        );
        assert!(unpack(b"not a package", "x").is_err());
    }

    #[test]
    fn takes_the_macos_app_out_whole_with_its_modes_and_refuses_links() {
        let package = |extra: Option<tar::EntryType>| {
            let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
                Vec::new(),
                flate2::Compression::fast(),
            ));
            for (path, mode, body) in [
                ("package/LICENSE", 0o644, b"MIT".as_slice()),
                (
                    "package/dist/Open Computer Use.app/Contents/Info.plist",
                    0o644,
                    b"plist",
                ),
                (
                    "package/dist/Open Computer Use.app/Contents/MacOS/OpenComputerUse",
                    0o755,
                    b"exe",
                ),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(body.len() as u64);
                header.set_mode(mode);
                header.set_cksum();
                builder.append_data(&mut header, path, body).unwrap();
            }
            if let Some(kind) = extra {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(kind);
                header.set_size(0);
                header.set_cksum();
                builder
                    .append_link(
                        &mut header,
                        "package/dist/Open Computer Use.app/Contents/x",
                        "/etc/passwd",
                    )
                    .unwrap();
            }
            builder.into_inner().unwrap().finish().unwrap()
        };
        let files = unpack_folder(&package(None), MACOS_APP).unwrap();
        let found: Vec<(&str, u32)> = files
            .iter()
            .map(|(p, mode, _)| (p.to_str().unwrap(), *mode & 0o777))
            .collect();
        assert_eq!(
            found,
            [
                ("Contents/Info.plist", 0o644),
                ("Contents/MacOS/OpenComputerUse", 0o755)
            ]
        );
        let link = unpack_folder(&package(Some(tar::EntryType::Symlink)), MACOS_APP).unwrap_err();
        assert!(link.contains("unexpected entry"), "{link}");

        let dir = std::env::temp_dir().join(format!("perch-app-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let app = dir.join("Open Computer Use.app");
        std::fs::create_dir_all(app.join("Contents/old")).unwrap();
        place_folder(&files, &app).unwrap();
        // The app is replaced as a whole, and no staging folder is left.
        assert!(!app.join("Contents/old").exists());
        assert_eq!(
            std::fs::read(app.join("Contents/MacOS/OpenComputerUse")).unwrap(),
            b"exe"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(app.join("Contents/MacOS/OpenComputerUse"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replaces_a_program_in_one_step_and_leaves_no_staging_file() {
        let dir = std::env::temp_dir().join(format!("perch-place-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("program");
        place(b"one", &program).unwrap();
        place(b"two", &program).unwrap();
        assert_eq!(std::fs::read(&program).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Serves `response` (a whole HTTP response) to each connection on a local port; `stall` keeps the
    /// connection open afterwards. The URL of its one file.
    fn serve(responses: Vec<Vec<u8>>, stall: bool) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut request = [0; 2048];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(&response);
                if stall {
                    std::thread::sleep(Duration::from_secs(3));
                }
            }
        });
        format!("http://127.0.0.1:{port}/file")
    }

    fn ok(body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        response
    }

    fn sha256_of(bytes: &[u8]) -> String {
        hex(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, bytes).as_ref())
    }

    #[tokio::test]
    async fn a_download_is_used_only_when_it_matches_its_checksum() {
        crate::install_tls();
        let url = serve(vec![ok(b"program"), ok(b"program"), ok(b"program")], false);
        let sum = sha256_of(b"program");
        assert_eq!(
            download_within(&url, &sum, 1024, IDLE).await.unwrap(),
            b"program"
        );
        let wrong = download_within(&url, &sha256_of(b"other"), 1024, IDLE)
            .await
            .unwrap_err();
        assert!(wrong.contains("is not the file perch expects"), "{wrong}");
        assert!(wrong.contains("nothing was installed"), "{wrong}");
        // Over the size cap, by its Content-Length and no further than that.
        let big = download_within(&url, &sum, 3, IDLE).await.unwrap_err();
        assert!(big.contains("is larger than"), "{big}");
    }

    #[tokio::test]
    async fn a_download_says_what_went_wrong() {
        crate::install_tls();
        let missing = serve(
            vec![
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_vec(),
            ],
            false,
        );
        let error = download_within(&missing, "x", 1024, IDLE)
            .await
            .unwrap_err();
        assert!(error.ends_with("HTTP 404"), "{error}");
        // A body with no Content-Length is cut at the cap too.
        let streamed = serve(
            vec![b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n0123456789".to_vec()],
            false,
        );
        let error = download_within(&streamed, "x", 4, IDLE).await.unwrap_err();
        assert!(error.contains("is larger than"), "{error}");
        // The server sends the headers and then nothing.
        let stalled = serve(
            vec![b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nab".to_vec()],
            true,
        );
        let error = download_within(&stalled, "x", 1024, Duration::from_millis(200))
            .await
            .unwrap_err();
        assert!(error.contains("no data for"), "{error}");
        // A redirect is followed, as GitHub's release downloads need.
        let target = serve(vec![ok(b"moved")], false);
        let redirect = serve(
            vec![format!("HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()],
            false,
        );
        let body = download_within(&redirect, &sha256_of(b"moved"), 1024, IDLE).await;
        assert_eq!(body.unwrap(), b"moved");
    }

    #[test]
    fn a_program_in_the_data_folder_runs_only_when_it_is_the_pinned_one() {
        let dir = std::env::temp_dir().join(format!("perch-pinned-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("program");
        std::fs::write(&program, b"genuine").unwrap();
        assert!(is_pinned(&program, &sha256_of(b"genuine")));
        let planted = dir.join("planted");
        std::fs::write(&planted, b"planted").unwrap();
        assert!(!is_pinned(&planted, &sha256_of(b"genuine")));
        assert!(!is_pinned(&dir.join("missing"), &sha256_of(b"genuine")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_data_folder_is_taken_back_from_group_and_world_writing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("perch-private-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        keep_private(&dir).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o022, 0);
        assert_eq!(mode & 0o700, 0o700);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn old_versions_of_a_program_are_removed_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("perch-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let names = [
            "computer-use-linux-0.7.53",
            "computer-use-linux-0.7.68",
            "computer-use-linux-0.7.72",
            "computer-use-linux-notes",
            "open-computer-use-1.2.0",
        ];
        for name in names {
            std::fs::create_dir_all(dir.join(name)).unwrap();
        }
        std::fs::write(dir.join("computer-use-linux-0.7.1"), b"a file").unwrap();
        prune_old_versions(&dir, "computer-use-linux", "0.7.72");
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "computer-use-linux-0.7.1",
                "computer-use-linux-0.7.72",
                "computer-use-linux-notes",
                "open-computer-use-1.2.0",
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
