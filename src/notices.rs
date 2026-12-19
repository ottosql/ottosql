//! Help → Third-Party Notices (design/help-menu-notices.html, 2026-12-19): the
//! notices page every release package carries, THIRD-PARTY-NOTICES.html, opened
//! in the default browser, with OttoSQL's own LICENSE.txt beside it. The release
//! builds put both there (scripts/notices.sh); a copy built from source has
//! neither, and its Help doesn't offer the item.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The page's file name, as the packages have it.
pub const PAGE: &str = "THIRD-PARTY-NOTICES.html";

/// OttoSQL's own licence, beside the page, which links to it.
pub const LICENCE: &str = "LICENSE.txt";

/// The folder in Downloads the page is copied to on Linux.
pub const LINUX_FOLDER: &str = "OttoSQL third-party notices";

/// Where a package puts the page for the program at `exe`: in the app bundle's
/// Contents/Resources on macOS, beside the program elsewhere.
pub fn beside(exe: &Path, mac: bool) -> Option<PathBuf> {
    let dir = exe.parent()?;
    Some(if mac { dir.parent()?.join("Resources").join(PAGE) } else { dir.join(PAGE) })
}

/// The page this copy of OttoSQL came with, if it came with one. Looked for once:
/// it doesn't come or go while the app runs.
pub fn page() -> Option<&'static Path> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            let exe = std::env::current_exe().ok()?;
            let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
            beside(&exe, cfg!(target_os = "macos")).filter(|page| page.is_file())
        })
        .as_deref()
}

/// Opens the page in the default browser, if there is one. On Linux it's inside
/// the AppImage, mounted under /tmp while OttoSQL runs, and a browser installed
/// as a snap (Ubuntu's Firefox) has a /tmp of its own: there a copy in Downloads
/// is opened instead (decided 2026-12-19).
pub fn open(ctx: &egui::Context) {
    let Some(page) = page() else { return };
    let folder = cfg!(target_os = "linux").then(|| {
        let dirs = directories::UserDirs::new()?;
        Some(dirs.download_dir().unwrap_or(dirs.home_dir()).join(LINUX_FOLDER))
    });
    open_from(ctx, page, folder.flatten().as_deref());
}

/// Opens `page`, or, given `folder`, a copy of it made there, with the licence;
/// the page itself if the copy can't be made.
pub fn open_from(ctx: &egui::Context, page: &Path, folder: Option<&Path>) {
    let shown = match folder.map(|folder| copy_into(page, folder)) {
        Some(Ok(copy)) => copy,
        Some(Err(e)) => {
            eprintln!("OttoSQL: couldn't copy the third-party notices for the browser: {e}");
            page.to_path_buf()
        }
        None => page.to_path_buf(),
    };
    // A path, not a URL: the browser opener makes it a file URL, escaped.
    ctx.open_url(egui::OpenUrl::new_tab(shown.display()));
}

/// Copies `page`, and the licence beside it if there is one, into `folder`,
/// replacing what an earlier version left there. Returns the page's copy.
pub fn copy_into(page: &Path, folder: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let copy = folder.join(PAGE);
    std::fs::copy(page, &copy)?;
    if let Some(licence) = page.parent().map(|dir| dir.join(LICENCE)).filter(|l| l.is_file()) {
        std::fs::copy(licence, folder.join(LICENCE))?;
    }
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_in_the_bundle_s_resources_on_macos_and_beside_the_program_elsewhere() {
        let mac = Path::new("/Applications/OttoSQL.app/Contents/MacOS/OttoSQL");
        assert_eq!(
            beside(mac, true).unwrap(),
            Path::new("/Applications/OttoSQL.app/Contents/Resources/THIRD-PARTY-NOTICES.html")
        );
        let linux = Path::new("/tmp/.mount_OttoSQabc/usr/bin/OttoSQL");
        assert_eq!(
            beside(linux, false).unwrap(),
            Path::new("/tmp/.mount_OttoSQabc/usr/bin/THIRD-PARTY-NOTICES.html")
        );
    }

    /// Built from source, there's no page beside the program, so the item isn't offered.
    #[test]
    fn a_copy_built_here_has_no_page() {
        assert_eq!(page(), None);
    }

    fn package(dir: &Path, licence: bool) -> PathBuf {
        let page = dir.join(PAGE);
        std::fs::write(&page, "<h1>Third-party notices</h1>").unwrap();
        if licence {
            std::fs::write(dir.join(LICENCE), "GNU GENERAL PUBLIC LICENSE").unwrap();
        }
        page
    }

    fn opened(page: &Path, folder: Option<&Path>) -> Vec<String> {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| open_from(ui.ctx(), page, folder));
        // No renderer here to hand the frame's textures to.
        out.textures_delta.clear();
        out.platform_output
            .commands
            .iter()
            .filter_map(|c| match c {
                egui::OutputCommand::OpenUrl(url) => Some(url.url.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_page_opens_where_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let page = package(dir.path(), true);
        assert_eq!(opened(&page, None), [page.display().to_string()]);
    }

    /// Linux's way: the page and the licence it links to, copied where a snap's
    /// browser can read them, and that copy opened; a new version's replace them.
    #[test]
    fn a_copy_with_the_licence_opens_from_the_folder_given() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("usr/bin");
        std::fs::create_dir_all(&app).unwrap();
        let page = package(&app, true);
        let folder = dir.path().join("Downloads").join(LINUX_FOLDER);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(PAGE), "an earlier version's").unwrap();

        assert_eq!(opened(&page, Some(&folder)), [folder.join(PAGE).display().to_string()]);
        assert_eq!(std::fs::read_to_string(folder.join(PAGE)).unwrap(), "<h1>Third-party notices</h1>");
        assert_eq!(std::fs::read_to_string(folder.join(LICENCE)).unwrap(), "GNU GENERAL PUBLIC LICENSE");
    }

    /// Where the copy can't be made, the page itself still opens.
    #[test]
    fn without_a_copy_the_page_itself_opens() {
        let dir = tempfile::tempdir().unwrap();
        let page = package(dir.path(), false);
        let blocked = dir.path().join("a file, not a folder");
        std::fs::write(&blocked, "").unwrap();
        assert_eq!(opened(&page, Some(&blocked.join("inside"))), [page.display().to_string()]);
    }
}
