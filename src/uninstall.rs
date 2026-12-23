use std::{fs, os::unix::fs::MetadataExt, path::Path};

use anyhow::{Context, Result, ensure};

use crate::{
    common::{
        files::{Image, require_regular_ancestors},
        paths::{LEGACY_PACKAGE_EXECUTABLE, Paths, portable_bin},
        process, terminal,
    },
    profiles::has_managed_header,
    state::Store,
};

const PACKAGE_ID: &str = "org.gitprofilemanager.gpm";
const PATH_ENTRY: &str = "/private/etc/paths.d/gpm";
const PKGUTIL: &str = "/usr/sbin/pkgutil";
const SUDO: &str = "/usr/bin/sudo";

#[derive(PartialEq, Eq)]
enum Kind {
    Package,
    Portable,
}

#[derive(PartialEq, Eq)]
struct Installation {
    kind: Kind,
    device: u64,
    inode: u64,
}

impl Installation {
    fn inspect(paths: &Paths) -> Result<Self> {
        require_regular_ancestors(&paths.exe)?;
        let metadata = fs::symlink_metadata(&paths.exe)?;
        ensure!(
            metadata.is_file() && metadata.nlink() == 1,
            "Refusing to uninstall a linked or special executable: {}",
            paths.exe.display()
        );

        let kind = if paths.exe == Path::new(LEGACY_PACKAGE_EXECUTABLE) {
            ensure!(
                metadata.uid() == 0,
                "The package executable is not owned by root."
            );
            verify_package()?;
            Kind::Package
        } else {
            let bin = portable_bin(&paths.home, &paths.exe)
                .filter(|_| paths.exe.ends_with(env!("CARGO_BIN_NAME")))
                .context("This executable is not a supported package or portable install. Use its original installation method to remove it.")?;
            let owner = fs::metadata(&paths.home)?.uid();
            ensure!(
                metadata.uid() == owner && fs::metadata(bin)?.uid() == owner,
                "The portable executable and its bin directory must be user-owned."
            );
            let install_root = bin.parent().context("The bin directory has no parent.")?;
            ensure!(
                !install_root.join(".crates2.json").try_exists()?
                    && !install_root.join(".crates.toml").try_exists()?,
                "This bin directory is managed by Cargo. Detach managed profiles before running `cargo uninstall gitprofilemanager`."
            );
            Kind::Portable
        };
        Ok(Self {
            kind,
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    fn remove(&self, paths: &Paths) -> Result<()> {
        match self.kind {
            Kind::Package => {
                process::interactive(
                    process::command(Path::new(SUDO)).args(["/bin/rm", "-f", "--", PATH_ENTRY]),
                    "remove the package PATH entry",
                )?;
                process::interactive(
                    process::command(Path::new(SUDO)).args([
                        "/bin/rm",
                        "--",
                        LEGACY_PACKAGE_EXECUTABLE,
                    ]),
                    "remove the package executable",
                )?;
                process::interactive(
                    process::command(Path::new(SUDO)).args([PKGUTIL, "--forget", PACKAGE_ID]),
                    "forget the gpm package receipt",
                )
                .context("Package files were removed. To retry receipt cleanup, run `sudo /usr/sbin/pkgutil --forget org.gitprofilemanager.gpm`.")?;
            }
            Kind::Portable => fs::remove_file(&paths.exe)
                .with_context(|| format!("Remove {}", paths.exe.display()))?,
        }
        Ok(())
    }
}

pub fn run(paths: &Paths, store: &Store, preview: bool) -> Result<()> {
    let install = Installation::inspect(paths)?;
    println!(
        "Uninstall plan:\n  Remove executable: {}",
        paths.exe.display()
    );
    if install.kind == Kind::Package {
        println!("  Remove package PATH registration: {PATH_ENTRY}");
        println!("  Forget package receipt: {PACKAGE_ID}");
        println!(
            "  This is a system-wide install. Other users must detach any managed profiles first."
        );
        println!("  macOS will ask for administrator approval if needed.");
    }
    println!("  Keep private state: {}", paths.state.display());
    println!("  Keep Git configuration, repositories, credentials, and shell startup files.");

    if let Some(reason) = configuration_blocker(paths, store)? {
        if !preview {
            anyhow::bail!("{reason}");
        }
        println!("Uninstall blocked: {reason}");
    }
    if preview {
        return Ok(());
    }
    terminal::require()?;
    if !terminal::confirm("Uninstall this copy of gpm?")? {
        println!("Uninstall canceled; nothing was removed.");
        return Ok(());
    }

    if let Some(reason) = configuration_blocker(paths, &Store::load(paths)?)? {
        anyhow::bail!("{reason}");
    }
    ensure!(
        Installation::inspect(paths)? == install,
        "The executable changed after review. Run uninstall again to inspect the new copy."
    );
    install.remove(paths)?;
    println!("gpm uninstalled. No shell startup files were changed.");
    Ok(())
}

fn configuration_blocker(paths: &Paths, store: &Store) -> Result<Option<&'static str>> {
    if !store.current()?.profiles.entries.is_empty() {
        return Ok(Some(
            "Managed profiles are active. Review `gpm nuke --preview` and restore with `gpm nuke`, or remove each profile before uninstalling.",
        ));
    }

    let default_global = paths.home.join(".gitconfig");
    for global in std::iter::once(&paths.global)
        .chain((default_global != paths.global).then_some(&default_global))
    {
        if let Image::File { bytes, .. } = Image::capture(global)?
            && has_managed_header(&bytes)
        {
            return Ok(Some(
                "Git configuration is still managed by gpm. Use the original state directory and Git config and restore them before uninstalling.",
            ));
        }
    }
    Ok(None)
}

fn verify_package() -> Result<()> {
    let receipt = process::checked(
        process::command(Path::new(PKGUTIL)).args(["--files", PACKAGE_ID]),
        "inspect the gpm package receipt",
    )
    .context("This copy could not be verified as the gpm installer package.")?;
    let files = String::from_utf8(receipt.stdout)?;
    let binary = LEGACY_PACKAGE_EXECUTABLE.trim_start_matches('/');
    let registration = PATH_ENTRY.trim_start_matches('/');
    for expected in [binary, registration] {
        ensure!(
            files
                .lines()
                .any(|entry| entry.trim_start_matches("./") == expected),
            "The gpm installer receipt does not own /{expected}."
        );
    }
    match Image::capture(Path::new(PATH_ENTRY))? {
        Image::Missing => Ok(()),
        Image::File { bytes, .. } if bytes == b"/usr/local/bin\n" => Ok(()),
        _ => anyhow::bail!(
            "The package PATH registration was modified; refusing to remove {PATH_ENTRY}."
        ),
    }
}
