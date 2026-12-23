//! The marker file, `.rondun-project`, inside each project folder (plan 07, section 2 and
//! 5.1): `{"project":"<id>","name":"<name>"}`. It ties the folder to its project. A folder with
//! another project's marker, or none, is never synced into; the folder then reads `missing`
//! (3.8). It is never synced and never shown.

use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;

/// The marker's file name: `rules`' word. `check_path` refuses it as a file's last part.
pub use rules::project_file::MARKER;

/// What the marker says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    pub project: String,
    pub name: String,
    /// The team's project this one's files go into, while a join moves them (`super::joined`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub into: Option<String>,
}

impl Marker {
    /// The marker in `folder`, or `None` when there is none or it can't be read as one.
    pub fn read(folder: &Path) -> Option<Marker> {
        let bytes = std::fs::read(platform::long_path(&folder.join(MARKER))).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Whether `folder` is this project's: its marker names `project`.
    pub fn is_of(folder: &Path, project: &str) -> bool {
        Marker::read(folder).is_some_and(|m| m.project == project)
    }

    /// Makes `folder` (and its parents) and writes the marker in it, whole. A folder that already
    /// holds another project's marker is refused: it is never taken over.
    pub fn place(&self, folder: &Path) -> io::Result<()> {
        if let Some(other) = Marker::read(folder)
            && other.project != self.project
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "{} belongs to another project ({})",
                    folder.display(),
                    other.name
                ),
            ));
        }
        std::fs::create_dir_all(platform::long_path(folder))?;
        let mut bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        bytes.push(b'\n');
        platform::replace_file(&platform::long_path(&folder.join(MARKER)), &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_a_projects_only_with_its_marker_and_is_never_taken_over() {
        let dir = std::env::temp_dir().join(format!("as-marker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let folder = dir.join("shop");
        assert!(!Marker::is_of(&folder, "p1"));
        let shop = Marker {
            project: "p1".into(),
            name: "shop".into(),
            into: None,
        };
        shop.place(&folder).unwrap();
        shop.place(&folder).unwrap();
        assert!(Marker::is_of(&folder, "p1"));
        assert!(!Marker::is_of(&folder, "p2"));
        let other = Marker {
            project: "p2".into(),
            name: "brand".into(),
            into: None,
        };
        assert_eq!(
            other.place(&folder).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(Marker::is_of(&folder, "p1"));
        std::fs::write(folder.join(MARKER), b"not json").unwrap();
        assert_eq!(Marker::read(&folder), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
