//! CSV export.

use crate::tree::{NodeId, Tree};
use std::io::{self, Write};

/// Writes `Path,Type,Size,Size on disk,Files,Folders,Modified` for `root` and all its
/// descendants, parents first. UTF-8 with BOM and CRLF line ends so Excel opens it correctly;
/// fields are quoted per RFC 4180. `Modified` is an ISO date or empty. `Type` is `Folder`,
/// `File` or `Link`. Cells starting with `=`, `+`, `-`, `@` are left as-is only if they are paths
/// or numbers we generated ourselves (every path is absolute, so no formula can start a cell).
pub fn csv(_tree: &Tree, _root: NodeId, _out: &mut impl Write) -> io::Result<()> {
    todo!()
}
