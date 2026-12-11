//! The desktop programs perch drives: computer-use-linux on Linux and open-computer-use
//! on Windows and macOS. perch names one version of each and downloads it from its GitHub release
//! the first time it is needed, into perch's data folder. Every file is checked against
//! the SHA-256 written here before it is used.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// The version perch is measured against; `DEVELOPMENT.md` says how to move to a new one.
pub const COMPUTER_USE_LINUX: &str = "0.7.53";
pub const OPEN_COMPUTER_USE: &str = "1.3.0";

/// A release file: its name there and its SHA-256.
type Asset = (&'static str, &'static str);

/// computer-use-linux's program, its COSMIC helper and its tray indicator.
#[cfg(target_arch = "aarch64")]
const LINUX_ASSETS: [Asset; 3] = [
    (
        "computer-use-linux-aarch64-unknown-linux-gnu",
        "296c1c2f26ac595a7a92ddae0b086c6edd9528b1d8f25e9c868e7908bbf2a9cd",
    ),
    (
        "computer-use-linux-cosmic-aarch64-unknown-linux-gnu",
        "bc7f0a1ca28d96012e894f652aa93aea15ecfb974797684dfb7855f188795c83",
    ),
    (
        "computer-use-linux-indicator-aarch64-unknown-linux-gnu",
        "08adc92b1c7a2b95a88c4bf6bc4f55764b9c70bafcf773933dd219620ffbef7c",
    ),
];
#[cfg(not(target_arch = "aarch64"))]
const LINUX_ASSETS: [Asset; 3] = [
    (
        "computer-use-linux-x86_64-unknown-linux-gnu",
        "9105b0caefe67881bd9549a51c59252d2f1dfe4306d9cc71be0091cd3085d122",
    ),
    (
        "computer-use-linux-cosmic-x86_64-unknown-linux-gnu",
        "e4aa5ce948d63f4a815b7abd2cc177ccfa06ee1d366000343ac8ed84ea666158",
    ),
    (
        "computer-use-linux-indicator-x86_64-unknown-linux-gnu",
        "8cd75ee0394ff11f5176a5b7898989b9f40a29fd2083cab2a230285749bf642b",
    ),
];

/// open-computer-use publishes one npm package file with the programs for every system inside.
const OPEN_COMPUTER_USE_PACKAGE: Asset = (
    "opensymph-open-computer-use-1.3.0.tgz",
    "e800b756424118c9afc9d18950a91a12e954831fbecb6ea2ac060967d325dc1c",
);

/// A download that receives nothing for this long is stalled.
const IDLE: Duration = Duration::from_secs(30);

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
    let failed = |why: String| format!("could not download {url}: {why}");
    let client = reqwest::Client::builder()
        .connect_timeout(IDLE)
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
    let mut body = Vec::new();
    loop {
        match tokio::time::timeout(IDLE, response.chunk()).await {
            Err(_) => return Err(failed(format!("no data for {} s", IDLE.as_secs()))),
            Ok(Err(e)) => return Err(failed(e.to_string())),
            Ok(Ok(None)) => break,
            Ok(Ok(Some(chunk))) => body.extend_from_slice(&chunk),
        }
    }
    let actual = hex(ring::digest::digest(&ring::digest::SHA256, &body).as_ref());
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

fn folder(name: &str, version: &str) -> Result<PathBuf, String> {
    let dir = data_dir()?.join(format!("{name}-{version}"));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    Ok(dir)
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
    if programs.main.exists() {
        return Ok(programs);
    }
    eprintln!(
        "perch: downloading computer-use-linux {COMPUTER_USE_LINUX} to {} (17 MB, once)",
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
    }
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
}
