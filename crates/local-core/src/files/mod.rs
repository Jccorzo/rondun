//! Project files on this machine (plan 07, sections 3.6 to 3.9 and 5): a folder of plain files
//! per project, the local history of every content in the blob folder, and the pass that scans
//! the folder, sends what changed and fetches what the team changed. The files-core area owns
//! this folder; `cloud` is the files-hook area's.
//!
//! - [`blobs`]: every content a file had on this machine, once, under its SHA-256;
//! - [`scan`]: walking a project folder without following links, and recording what changed;
//! - [`marker`]: the `.agent-sync-project` file that ties a folder to its project;
//! - [`push`]: what is held back, what a write sends, and how each answer is sorted;
//! - [`cloud`]: the files of a cloud sandbox, beside its checkout.

pub mod blobs;
pub mod cloud;
pub mod marker;
pub mod push;
pub mod scan;

pub use marker::{MARKER, Marker};
