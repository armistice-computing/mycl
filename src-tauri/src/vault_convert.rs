//! Convert an already-selected descriptor. The caller owns the private output
//! parent (including cleanup if its ticket expires during publication).
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use supported::convert;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn convert(
    _: &str,
    _: std::fs::File,
    _: &std::path::Path,
    _: Option<(u64, u64)>,
    _: impl Fn() -> bool,
) -> Result<serde_json::Value, String> {
    Err("Conversion is unavailable on this platform.".into())
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod supported {
    use serde_json::{json, Value};
    use std::{
        ffi::{CStr, OsStr},
        fs::{self, File, Metadata},
        io::{Read, Write},
        os::{
            fd::{FromRawFd, IntoRawFd},
            unix::{
                ffi::OsStrExt,
                fs::{MetadataExt, PermissionsExt},
            },
        },
        path::Path,
    };

    const BAD: &str = "Import source could not be read safely.";
    const LIMIT: &str = "Notebook exceeds import limits.";
    const FAILED: &str = "Conversion failed.";
    const MAX_ENTRIES: usize = 20_000;
    const MAX_DEPTH: usize = 16;
    const MAX_BYTES: u64 = 512 << 20;

    struct TicketReader<'a, F>(&'a File, &'a F);
    impl<F: Fn() -> bool> Read for TicketReader<'_, F> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if (self.1)() {
                return Err(std::io::Error::other("cancelled"));
            }
            let n = buf.len().min(64 * 1024);
            self.0.read(&mut buf[..n])
        }
    }

    struct Stage<F> {
        cancelled: F,
        excluded: Option<(u64, u64)>,
        device: u64,
        entries: usize,
        files: usize,
        bytes: u64,
    }

    impl<F: Fn() -> bool> Stage<F> {
        fn check(&self) -> Result<(), String> {
            if (self.cancelled)() {
                Err("cancelled".into())
            } else {
                Ok(())
            }
        }

        fn admit(&self, dev: u64, ino: u64) -> Result<(), String> {
            if self.excluded == Some((dev, ino)) || self.device != dev {
                return Err(BAD.into());
            }
            Ok(())
        }

        fn regular(&self, f: &File) -> Result<Metadata, String> {
            let m = f.metadata().map_err(|_| BAD)?;
            self.admit(m.dev(), m.ino())?;
            if !m.is_file() || m.nlink() != 1 {
                return Err(BAD.into());
            }
            Ok(m)
        }

        fn copy(&mut self, mut f: File, dest: &Path) -> Result<(), String> {
            self.check()?;
            let m = self.regular(&f)?;
            self.files += 1;
            if self.files > onenote_import::MAX_SECTIONS || m.len() > MAX_BYTES - self.bytes {
                return Err(LIMIT.into());
            }
            let mut out = File::create_new(dest).map_err(|_| BAD)?;
            let mut buf = [0; 64 * 1024];
            let mut copied = 0;
            loop {
                self.check()?;
                let n = f.read(&mut buf).map_err(|_| BAD)?;
                if n == 0 {
                    break;
                }
                copied += n as u64;
                if copied > m.len() {
                    return Err(BAD.into());
                }
                out.write_all(&buf[..n]).map_err(|_| BAD)?;
            }
            let after = self.regular(&f)?;
            if copied != m.len()
                || after.len() != copied
                || (after.ctime(), after.ctime_nsec()) != (m.ctime(), m.ctime_nsec())
            {
                return Err(BAD.into());
            }
            self.bytes += copied;
            Ok(())
        }

        fn walk(&mut self, dir: File, dest: &Path, depth: usize) -> Result<(), String> {
            self.check()?;
            let m = dir.metadata().map_err(|_| BAD)?;
            self.admit(m.dev(), m.ino())?;
            if !m.is_dir() {
                return Err(BAD.into());
            }
            let fd = dir.into_raw_fd();
            // fdopendir takes ownership only on success; closedir releases fd.
            let stream = unsafe { libc::fdopendir(fd) };
            if stream.is_null() {
                unsafe { libc::close(fd) };
                return Err(BAD.into());
            }
            struct Stream(*mut libc::DIR);
            impl Drop for Stream {
                fn drop(&mut self) {
                    unsafe {
                        libc::closedir(self.0);
                    }
                }
            }
            let stream = Stream(stream);
            loop {
                self.check()?;
                #[cfg(target_os = "macos")]
                unsafe {
                    *libc::__error() = 0;
                }
                #[cfg(target_os = "linux")]
                unsafe {
                    *libc::__errno_location() = 0;
                }
                let entry = unsafe { libc::readdir(stream.0) };
                if entry.is_null() {
                    return if std::io::Error::last_os_error().raw_os_error() == Some(0) {
                        Ok(())
                    } else {
                        Err(BAD.into())
                    };
                }
                let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
                let bytes = name.to_bytes();
                if bytes == b"." || bytes == b".." {
                    continue;
                }
                self.entries += 1;
                if self.entries > MAX_ENTRIES {
                    return Err(LIMIT.into());
                }
                let mut stat = unsafe { std::mem::zeroed::<libc::stat>() };
                if unsafe { libc::fstatat(fd, name.as_ptr(), &mut stat, libc::AT_SYMLINK_NOFOLLOW) }
                    != 0
                {
                    return Err(BAD.into());
                }
                let key = (stat.st_dev as u64, stat.st_ino as u64);
                self.admit(key.0, key.1)?;
                let directory = match stat.st_mode & libc::S_IFMT {
                    libc::S_IFDIR => true,
                    libc::S_IFREG if stat.st_nlink == 1 => false,
                    _ => return Err(BAD.into()),
                };
                if directory {
                    if bytes.starts_with(b".") || bytes.eq_ignore_ascii_case(b"OneNote_RecycleBin")
                    {
                        continue;
                    }
                    if depth >= MAX_DEPTH {
                        return Err(LIMIT.into());
                    }
                } else if !bytes
                    .get(bytes.len().saturating_sub(4)..)
                    .is_some_and(|s| s.eq_ignore_ascii_case(b".one"))
                {
                    continue;
                }
                let flags = libc::O_NOFOLLOW
                    | libc::O_RDONLY
                    | libc::O_NONBLOCK
                    | libc::O_CLOEXEC
                    | if directory { libc::O_DIRECTORY } else { 0 };
                let child = unsafe { libc::openat(fd, name.as_ptr(), flags) };
                if child < 0 {
                    return Err(BAD.into());
                }
                let child = unsafe { File::from_raw_fd(child) };
                let m = child.metadata().map_err(|_| BAD)?;
                if (m.dev(), m.ino()) != key || directory != m.is_dir() {
                    return Err(BAD.into());
                }
                let child_path = dest.join(OsStr::from_bytes(bytes));
                if directory {
                    fs::create_dir(&child_path).map_err(|_| BAD)?;
                    self.walk(child, &child_path, depth + 1)?;
                } else {
                    self.copy(child, &child_path)?;
                }
            }
        }
    }

    pub(crate) fn convert(
        kind: &str,
        source: File,
        output: &Path,
        excluded_profile: Option<(u64, u64)>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Value, String> {
        let m = source.metadata().map_err(|_| BAD)?;
        let mut stage = Stage {
            cancelled,
            excluded: excluded_profile,
            device: m.dev(),
            entries: 0,
            files: 0,
            bytes: 0,
        };
        stage.check()?;
        stage.admit(m.dev(), m.ino())?;
        if kind == "trello" {
            let before = stage.regular(&source)?;
            let result =
                trello_import::vault::write_vault_summary(TicketReader(&source, &stage.cancelled), output);
            stage.check()?;
            let after = stage.regular(&source)?;
            if (before.len(), before.ctime(), before.ctime_nsec())
                != (after.len(), after.ctime(), after.ctime_nsec())
            {
                return Err(BAD.into());
            }
            let counts = result.map_err(|e| {
                if e.kind() == std::io::ErrorKind::InvalidData {
                    "Choose one board's .json export. In Trello, open the board menu, then Print, export and share > Export as JSON."
                } else {
                    FAILED
                }
            })?;
            #[derive(serde::Deserialize)]
            struct Report {
                ignored_actions: usize,
                orphan_comments: usize,
                malformed_comments: usize,
                order_omitted: bool,
                wires_omitted: usize,
                titles_shortened: usize,
            }
            let report: Report = serde_json::from_reader(
                File::open(output.join("report.json")).map_err(|_| FAILED)?,
            )
            .map_err(|_| FAILED)?;
            stage.check()?;
            let mut notes = vec![
                "Attachments stay links; their files are not downloaded.".to_owned(),
                "A board export can leave out older comments.".to_owned(),
            ];
            for (count, label) in [
                (report.ignored_actions, "Board activity other than comments was left out"),
                (report.orphan_comments, "Comments with absent cards omitted"),
                (report.malformed_comments, "Malformed comments omitted"),
                (report.wires_omitted, "Links between cards that stayed as text"),
                (report.titles_shortened, "Display titles shortened"),
            ] {
                if count != 0 {
                    notes.push(format!("{label}: {count}."));
                }
            }
            if report.order_omitted {
                notes.push("Manual order was omitted.".into());
            }
            return Ok(
                json!({"format":"trello","counts":[{"label":"lists","count":counts.lists},{"label":"cards","count":counts.cards},{"label":"checklist items","count":counts.checklist_items},{"label":"comments","count":counts.comments},{"label":"attachment links","count":counts.attachments}],"notes":notes}),
            );
        }
        if !matches!(kind, "onenote-folder" | "onenote-section") {
            return Err("Unsupported import format.".into());
        }
        let temp = tempfile::Builder::new()
            .prefix(".onenote-stage-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(output.parent().ok_or(FAILED)?)
            .map_err(|_| FAILED)?;
        let notebook = temp.path().join("Notebook");
        fs::create_dir(&notebook).map_err(|_| FAILED)?;
        if kind == "onenote-section" {
            stage.copy(source, &notebook.join("Section.one"))?;
        } else {
            stage.walk(source, &notebook, 0)?;
        }
        stage.check()?;
        let result = onenote_import::convert_bounded(&notebook, onenote_import::OutputLimits {
            bytes: 128 << 20,
            entries: 10_000,
            note_bytes: 32 << 20,
            attachment_bytes: 128 << 20,
        });
        stage.check()?;
        let converted = result.map_err(|e| if e == onenote_import::OUTPUT_LIMIT { LIMIT } else {
            "Choose a notebook folder containing readable .one sections, or select a single .one section."
        })?;
        // The converter budgets its generated output; upstream parser allocations
        // are separate. Check the actual tree against shared capture policy too.
        admit_output(&converted, || stage.check())?;
        stage.check()?;
        let result = onenote_import::write(&converted, output);
        stage.check()?;
        result.map_err(|_| FAILED)?;
        let r = &converted.report;
        let mut notes = Vec::new();
        if !r.notes.is_empty() {
            notes.push("See the OneNote import report for items changed or left out.".to_owned());
        }
        for (count, label) in [
            (
                stage.files.saturating_sub(r.sections),
                "Unreadable sections skipped",
            ),
            (r.ink, "Handwriting or drawing items not carried over"),
            (r.math, "Formulas carried over as plain text"),
            (r.unknown, "Unrecognized items"),
        ] {
            if count != 0 {
                notes.push(format!("{label}: {count}."));
            }
        }
        Ok(
            json!({"format":"onenote","counts":[{"label":"sections","count":r.sections},{"label":"pages","count":r.pages},{"label":"pictures and files","count":r.pictures+r.attached_files}],"notes":notes}),
        )
    }

    fn admit_output(
        output: &onenote_import::Output,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        use crate::vault_preflight::{Admission, Limits};
        let mut admission = Admission::new(Limits::default());
        let mut directories = std::collections::HashSet::new();
        for (path, data) in &output.files {
            check()?;
            let (_, kind) = admission.admit(path, false).map_err(|_| LIMIT)?;
            admission
                .account(kind, &mut 0, data.len())
                .map_err(|_| LIMIT)?;
            for (i, _) in path.match_indices('/') {
                let dir = &path[..i];
                if directories.insert(dir) {
                    admission.admit(dir, true).map_err(|_| LIMIT)?;
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{cell::Cell, os::unix::fs::symlink};
        fn stage(dir: &Path) -> Stage<impl Fn() -> bool> {
            Stage {
                cancelled: || false,
                excluded: None,
                device: dir.metadata().unwrap().dev(),
                entries: 0,
                files: 0,
                bytes: 0,
            }
        }
        #[test]
        fn walk_uses_selected_directory_not_its_replacement() {
            let t = tempfile::tempdir().unwrap();
            let src = t.path().join("selected");
            let dst = t.path().join("staged");
            fs::create_dir_all(src.join("group")).unwrap();
            fs::create_dir(&dst).unwrap();
            fs::write(src.join("group/A.ONE"), b"original").unwrap();
            fs::write(src.join("group/ignored.pdf"), b"ignored").unwrap();
            let descriptor = File::open(&src).unwrap();
            fs::rename(&src, t.path().join("moved")).unwrap();
            fs::create_dir(&src).unwrap();
            fs::write(src.join("other.one"), b"replacement").unwrap();
            stage(&src).walk(descriptor, &dst, 0).unwrap();
            assert_eq!(fs::read(dst.join("group/A.ONE")).unwrap(), b"original");
            assert!(!dst.join("group/ignored.pdf").exists() && !dst.join("other.one").exists());
        }
        #[test]
        fn refuses_links_and_excluded_even_when_filtered() {
            let t = tempfile::tempdir().unwrap();
            let src = t.path().join("src");
            let dst = t.path().join("dst");
            fs::create_dir(&src).unwrap();
            fs::create_dir(&dst).unwrap();
            let outside = t.path().join("outside");
            fs::write(&outside, b"secret").unwrap();
            let link = src.join("a.one");
            for hard in [false, true] {
                if hard {
                    fs::hard_link(&outside, &link).unwrap();
                } else {
                    symlink(&outside, &link).unwrap();
                }
                assert_eq!(
                    stage(&src)
                        .walk(File::open(&src).unwrap(), &dst, 0)
                        .unwrap_err(),
                    BAD
                );
                fs::remove_file(&link).unwrap();
            }
            let ignored = src.join(".private");
            fs::create_dir(&ignored).unwrap();
            let m = ignored.metadata().unwrap();
            let mut s = stage(&src);
            s.excluded = Some((m.dev(), m.ino()));
            assert_eq!(s.walk(File::open(&src).unwrap(), &dst, 0).unwrap_err(), BAD);
            assert_eq!(fs::read_dir(&dst).unwrap().count(), 0);
        }
        #[test]
        fn copy_enforces_aggregate_and_cancels_between_chunks() {
            let t = tempfile::tempdir().unwrap();
            let src = t.path().join("test.one");
            fs::write(&src, vec![0; 150_000]).unwrap();
            let mut s = stage(t.path());
            s.bytes = MAX_BYTES - 1;
            assert_eq!(
                s.copy(File::open(&src).unwrap(), &t.path().join("large"))
                    .unwrap_err(),
                LIMIT
            );
            let calls = Cell::new(0);
            let mut s = Stage {
                cancelled: || {
                    calls.set(calls.get() + 1);
                    calls.get() >= 3
                },
                excluded: None,
                device: s.device,
                entries: 0,
                files: 0,
                bytes: 0,
            };
            let dest = t.path().join("partial");
            assert_eq!(
                s.copy(File::open(&src).unwrap(), &dest).unwrap_err(),
                "cancelled"
            );
            assert_eq!(dest.metadata().unwrap().len(), 65536);
        }
        #[test]
        fn trello_checks_root_exclusion_and_ticket_during_read() {
            let t = tempfile::tempdir().unwrap();
            let src = t.path().join("input");
            fs::write(&src, vec![b' '; 150_000]).unwrap();
            let dst = t.path().join("out");
            let m = src.metadata().unwrap();
            assert_eq!(
                convert(
                    "trello",
                    File::open(&src).unwrap(),
                    &dst,
                    Some((m.dev(), m.ino())),
                    || false
                )
                .unwrap_err(),
                BAD
            );
            let calls = Cell::new(0);
            assert_eq!(
                convert("trello", File::open(src).unwrap(), &dst, None, || {
                    calls.set(calls.get() + 1);
                    calls.get() >= 3
                })
                .unwrap_err(),
                "cancelled"
            );
            assert!(!dst.exists());
        }
        #[test]
        fn trello_converts_without_exposing_board_name() {
            let t = tempfile::tempdir().unwrap();
            let src = t.path().join("private-board");
            fs::write(
                &src,
                br#"{"id":"private-id","name":"private-name","lists":[],"cards":[]}"#,
            )
            .unwrap();
            let dst = t.path().join("vault");
            let summary =
                convert("trello", File::open(&src).unwrap(), &dst, None, || false).unwrap();
            assert_eq!(summary["counts"][0], json!({"label":"lists","count":0}));
            assert_eq!(summary["format"], "trello");
            assert!(!summary.to_string().contains("private"));
            assert!(dst.join("graph.json").is_file());
        }
        #[test]
        fn wrong_formats_are_actionable_and_do_not_leak_paths() {
            let t = tempfile::tempdir().unwrap();
            let src = t.path().join("secret-name");
            fs::write(&src, b"not an export").unwrap();
            for (kind, hint) in [("trello", "Export as JSON"), ("onenote-section", ".one")] {
                let err = convert(
                    kind,
                    File::open(&src).unwrap(),
                    &t.path().join("vault"),
                    None,
                    || false,
                )
                .unwrap_err();
                assert!(err.contains(hint) && !err.contains("secret-name") && !err.contains('/'));
                assert_eq!(fs::read_dir(t.path()).unwrap().count(), 1);
            }
        }
        #[test]
        fn output_budget_counts_directories_too() {
            let mut output = onenote_import::Output::default();
            for n in 0..5001 {
                output.put(format!("dir{n}/page.md"), vec![]);
            }
            assert_eq!(admit_output(&output, || Ok(())).unwrap_err(), LIMIT);
        }
    }
}
