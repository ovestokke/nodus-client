//! Package 1 local samples and exact UTF-8 drafts. No server model or credentials.
use std::{
    fs::{self, DirBuilder, File},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    sync::Arc,
};

pub struct Profile {
    root: PathBuf,
    _lock: File,
}

impl Profile {
    pub(crate) fn open(root: PathBuf) -> io::Result<Self> {
        private_dir(&root)?;
        // File locking is released on exit/crash; never unlink the locked inode.
        let lock = File::open(&root)?;
        lock.try_lock().map_err(io::Error::from)?;
        private_dir(&root.join("exports"))?;
        Ok(Self { root, _lock: lock })
    }

    pub fn save(&self, note: &Sample, source: &str) -> io::Result<()> {
        atomic_write(&self.root, &format!("{}.draft", note.id), source)
    }

    pub fn export(&self, note: &Sample, source: &str) -> io::Result<()> {
        atomic_write(
            &self.root.join("exports"),
            &format!("{}.md", note.id),
            source,
        )
    }

    pub fn recover(&self, note: &Sample, source: &str) -> io::Result<()> {
        let dir = self.root.join("exports");
        let mut file = tempfile::Builder::new()
            .prefix(&format!("{}.attempt-", note.id))
            .suffix(".md")
            .tempfile_in(&dir)?;
        file.write_all(source.as_bytes())?;
        file.as_file().sync_all()?;
        file.keep()?;
        File::open(dir)?.sync_all()
    }
}

fn private_dir(path: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let meta = fs::symlink_metadata(path)?;
            if meta.is_dir() && meta.mode() & 0o077 == 0 {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "test profile must be a private directory",
                ))
            }
        }
        Err(err) => Err(err),
    }
}

fn atomic_write(dir: &Path, name: &str, source: &str) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(source.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(dir.join(name))?;
    File::open(dir)?.sync_all()
}

pub struct Sample {
    id: String,
    pub title: String,
    pub source: Arc<str>,
    pub reopened: bool,
}

impl Sample {
    pub(crate) fn new(id: &str, title: &str, source: impl Into<Arc<str>>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            source: source.into(),
            reopened: false,
        }
    }
}

#[derive(serde::Deserialize)]
struct Corpus {
    schema: String,
    cases: Vec<Case>,
}

#[derive(serde::Deserialize)]
struct Case {
    id: String,
    source: String,
}

pub fn load() -> anyhow::Result<(Profile, Vec<Sample>)> {
    let root = if let Some(path) = std::env::var_os("NODUS_PROFILE_DIR") {
        PathBuf::from(path)
    } else {
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
            })
            .ok_or_else(|| io::Error::other("no state directory"))?;
        fs::create_dir_all(&state)?;
        state.join("nodus-desktop-samples")
    };
    let profile = Profile::open(root)?;
    let mut samples = vec![
        Sample::new("north-jetty", "North jetty field notes", long_sample()),
        Sample::new(
            "works-list",
            "Boathouse repairs",
            "## Sunday\n\n- [x] Measure the frame\n- [ ] Bring the spare hinges\n\n> Leave the west door unlatched until the paint dries.\n",
        ),
        Sample::new(
            "tide-card",
            "Tide readings",
            "| Time | Wind | Height |\n| :--- | :---: | ---: |\n| 06:10 | NW | 1.4 m |\n| 13:48 | W | 0.2 m |\n\nWait for the second ebb.\n",
        ),
        Sample::new(
            "survey-original",
            "Survey card (original line endings)",
            "\u{feff}## Survey card\r\n\r\nOuter wall\rLow-water mark\n\tÅlesund 🧭  ",
        ),
    ];
    if let Some(path) = std::env::var_os("NODUS_CORPUS") {
        let corpus: Corpus = serde_json::from_reader(File::open(path)?)?;
        anyhow::ensure!(
            corpus.schema == "nodus.markdown-corpus/v1",
            "unknown Markdown corpus schema"
        );
        let mut ids = std::collections::HashSet::new();
        for case in corpus.cases {
            anyhow::ensure!(
                !case.id.is_empty()
                    && case
                        .id
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                    && ids.insert(case.id.clone()),
                "invalid or duplicate corpus ID"
            );
            samples.push(Sample::new(
                &format!("corpus-{}", case.id),
                &case.id,
                case.source,
            ));
        }
    }
    if std::env::var_os("NODUS_BENCHMARK").is_some() {
        for i in 1..=128 {
            let name = format!("Sounding log {i:03}");
            samples.push(Sample::new(&format!("sounding-{i:03}"), &name, format!("## {name}\n\nSynthetic harbour survey. Check the bell buoy, then record the depth.\n")));
        }
    }
    for note in &mut samples {
        match fs::read_to_string(profile.root.join(format!("{}.draft", note.id))) {
            Ok(source) => {
                note.source = source.into();
                note.reopened = true;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => return Err(err.into()),
        }
    }
    Ok((profile, samples))
}

fn long_sample() -> String {
    let mut source = String::from(
        "\u{feff}## Walk the outer wall\n\nThe rain stopped before the morning crossing. At the bend, check the seal on the tide gauge and write down the time before calling the station.\n\n> Recheck the low-water mark after the next storm.\n\n- [x] Pack a dry pencil\n- [ ] Photograph the red beacon\n\n",
    );
    for i in 1..=120 {
        use std::fmt::Write as _;
        let _ = write!(
            source,
            "### Station {i:03}\n\nOne pass along the stone steps, then a slower pass along the shore. The board reads **vær, strøm og bølger**. Record the next reading before dark.  \n\tGauge reference: S-{i:03}\n\n"
        );
    }
    source.push_str("End of survey — Ålesund 🧭");
    source
}

/// The pinned widget treats every CR as half of CRLF when navigating.
/// Do not allow unproven CR sources (including a newly pasted CR) into its draft path.
pub fn editable(source: &str) -> bool {
    !source.contains('\r')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_atomic_draft_and_export_preserve_exact_bytes() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("profile");
        let note = Sample::new("test", "Test", "");
        let source = "\u{feff}a\r\nb\rc\n\tÅ 🧭  ";
        let profile = Profile::open(root.clone()).unwrap();
        assert!(Profile::open(root.clone()).is_err());
        profile.save(&note, source).unwrap();
        profile.export(&note, source).unwrap();
        drop(profile);
        let _reopened = Profile::open(root.clone()).unwrap();
        for name in ["test.draft", "exports/test.md"] {
            let path = root.join(name);
            assert_eq!(fs::read(&path).unwrap(), source.as_bytes());
            assert_eq!(fs::metadata(path).unwrap().mode() & 0o077, 0);
        }
        assert!(!editable(source));
        assert!(editable("\u{feff}\tÅ 🧭  \n"));
    }
}
