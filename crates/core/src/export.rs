//! CSV export.

use crate::format;
use crate::tree::{NodeId, SizeMetric, Tree, flags};
use std::io::{self, BufWriter, Write};

/// Writes `Path,Type,Size,Size on disk,Files,Folders,Modified` for `root` and all its
/// descendants, parents first. UTF-8 with BOM and CRLF line ends so Excel opens it correctly;
/// fields are quoted per RFC 4180. `Modified` is an ISO date or empty. `Type` is `Folder`,
/// `File` or `Link`. Cells starting with `=`, `+`, `-`, `@` are left as-is only if they are paths
/// or numbers we generated ourselves (every path is absolute, so no formula can start a cell).
///
/// `Link` covers symbolic links, junctions and further names of an already counted file.
pub fn csv(tree: &Tree, root: NodeId, out: &mut impl Write) -> io::Result<()> {
    let mut out = BufWriter::with_capacity(1 << 16, out);
    out.write_all(b"\xEF\xBB\xBFPath,Type,Size,Size on disk,Files,Folders,Modified\r\n")?;

    let mut path = tree.path(root);
    if !tree.is_removed(root) {
        row(tree, root, &path, &mut out)?;
    }
    // Each entry remembers how much of `path` belongs to its parent folder.
    let mut stack = Vec::new();
    push_children(tree, root, &mut path, &mut stack);
    while let Some((id, parent_len)) = stack.pop() {
        path.truncate(parent_len);
        path.push_str(tree.name(id));
        row(tree, id, &path, &mut out)?;
        push_children(tree, id, &mut path, &mut stack);
    }
    out.flush()
}

fn push_children(tree: &Tree, id: NodeId, path: &mut String, stack: &mut Vec<(NodeId, usize)>) {
    if !path.ends_with(['\\', '/']) {
        path.push('\\');
    }
    let start = stack.len();
    stack.extend(tree.children(id).map(|child| (child, path.len())));
    stack[start..].reverse();
}

fn row(tree: &Tree, id: NodeId, path: &str, out: &mut impl Write) -> io::Result<()> {
    field(path, out)?;
    let kind = if tree.has_flag(id, flags::REPARSE | flags::HARDLINK) {
        "Link"
    } else if tree.is_dir(id) {
        "Folder"
    } else {
        "File"
    };
    write!(
        out,
        ",{kind},{},{},{},{},",
        tree.size(id, SizeMetric::Logical),
        tree.size(id, SizeMetric::Allocated),
        tree.file_count(id),
        tree.dir_count(id),
    )?;
    if let Some(modified) = tree.modified(id) {
        out.write_all(format::date(modified.into()).as_bytes())?;
    }
    out.write_all(b"\r\n")
}

fn field(text: &str, out: &mut impl Write) -> io::Result<()> {
    if !text.contains([',', '"', '\r', '\n']) {
        return out.write_all(text.as_bytes());
    }
    out.write_all(b"\"")?;
    for (index, part) in text.split('"').enumerate() {
        if index > 0 {
            out.write_all(b"\"\"")?;
        }
        out.write_all(part.as_bytes())?;
    }
    out.write_all(b"\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Batch;
    use crate::tree::testing::{Dir, File, tree};

    const HEADER: &str = "\u{feff}Path,Type,Size,Size on disk,Files,Folders,Modified\r\n";

    fn export(tree: &Tree, root: NodeId) -> String {
        let mut out = Vec::new();
        csv(tree, root, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn writes_parents_first_with_bom_and_crlf() {
        let tree = tree(
            "C:\\",
            vec![
                Dir("A", vec![Dir("B", vec![File("x.bin", 5)]), File("y", 2)]),
                File("z", 1),
            ],
        );
        assert_eq!(
            export(&tree, NodeId::ROOT),
            format!(
                "{HEADER}C:\\,Folder,8,8,3,2,\r\n\
                 C:\\A,Folder,7,7,2,1,\r\n\
                 C:\\A\\B,Folder,5,5,1,0,\r\n\
                 C:\\A\\B\\x.bin,File,5,5,0,0,\r\n\
                 C:\\A\\y,File,2,2,0,0,\r\n\
                 C:\\z,File,1,1,0,0,\r\n"
            )
        );
    }

    #[test]
    fn exports_only_live_nodes_of_the_subtree() {
        let mut tree = tree(
            "C:\\Users\\me",
            vec![
                Dir("A", vec![Dir("gone", vec![File("x", 5)]), File("y", 2)]),
                File("z", 1),
            ],
        );
        let gone = tree.find("C:\\Users\\me\\A\\gone").unwrap();
        tree.remove(gone);
        let folder = tree.find("C:\\Users\\me\\A").unwrap();
        assert_eq!(
            export(&tree, folder),
            format!(
                "{HEADER}C:\\Users\\me\\A,Folder,2,2,1,0,\r\nC:\\Users\\me\\A\\y,File,2,2,0,0,\r\n"
            )
        );
        assert_eq!(export(&tree, gone), HEADER);
    }

    #[test]
    fn quotes_only_when_needed() {
        let tree = tree(
            "C:\\",
            vec![
                File("a,b", 4),
                File("say \"hi\"", 3),
                File("line\r\nbreak", 2),
                File("=1+1 é", 1),
            ],
        );
        let text = export(&tree, NodeId::ROOT);
        for expected in [
            "\r\n\"C:\\a,b\",File,4,",
            "\r\n\"C:\\say \"\"hi\"\"\",File,3,",
            "\r\n\"C:\\line\r\nbreak\",File,2,",
            "\r\nC:\\=1+1 é,File,1,",
        ] {
            assert!(text.contains(expected), "{expected:?} missing in {text:?}");
        }
    }

    #[test]
    fn links_sizes_and_dates() {
        let mut batch = Batch::new(0);
        batch.first_id = 1;
        batch.push("real.txt", 0, 4096, 10, 1_709_251_200);
        batch.push("same.txt", flags::HARDLINK, 0, 0, 0);
        batch.push("junction", flags::DIR | flags::REPARSE, 0, 0, 0);
        let tree = Tree::from_batches("D:\\", flags::DIR, vec![batch]);
        let text = export(&tree, NodeId::ROOT);
        assert!(text.contains("D:\\real.txt,File,10,4096,0,0,2024-03-01\r\n"));
        assert!(text.contains("D:\\same.txt,Link,0,0,0,0,\r\n"));
        assert!(text.contains("D:\\junction,Link,0,0,0,0,\r\n"));
    }

    #[test]
    fn reports_write_errors() {
        struct Full;
        impl Write for Full {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let error = csv(&tree("C:\\", vec![]), NodeId::ROOT, &mut Full).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    }
}
