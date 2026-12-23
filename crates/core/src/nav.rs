//! Back/forward history of zoomed folders.

use crate::tree::{NodeId, Remap, Tree};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct History {
    entries: Vec<NodeId>,
    position: usize,
}

impl Default for History {
    fn default() -> Self {
        Self {
            entries: vec![NodeId::ROOT],
            position: 0,
        }
    }
}

impl History {
    pub fn current(&self) -> NodeId {
        self.entries[self.position]
    }

    /// Navigates somewhere new, discarding forward entries. Staying put is a no-op.
    pub fn go(&mut self, node: NodeId) -> bool {
        if node == self.current() {
            return false;
        }
        self.entries.truncate(self.position + 1);
        self.entries.push(node);
        self.position += 1;
        true
    }

    pub fn can_back(&self) -> bool {
        self.position > 0
    }

    pub fn can_forward(&self) -> bool {
        self.position + 1 < self.entries.len()
    }

    pub fn back(&mut self) -> bool {
        let moved = self.can_back();
        self.position -= usize::from(moved);
        moved
    }

    pub fn forward(&mut self) -> bool {
        let moved = self.can_forward();
        self.position += usize::from(moved);
        moved
    }

    /// Drops removed folders after an edit, landing on the nearest surviving ancestor.
    pub fn prune(&mut self, tree: &Tree) {
        self.map(|mut node| {
            while tree.is_removed(node) {
                node = tree.parent(node).unwrap_or(NodeId::ROOT);
            }
            Some(node)
        });
    }

    /// Follows the folders to their new ids after the tree has been rebuilt. Entries that no
    /// longer exist are dropped; call [`Self::prune`] beforehand to keep their ancestors instead.
    pub fn remap(&mut self, remap: &Remap) {
        self.map(|node| remap.get(node));
    }

    fn map(&mut self, new: impl Fn(NodeId) -> Option<NodeId>) {
        let mut entries: Vec<NodeId> = Vec::with_capacity(self.entries.len());
        let mut position = 0;
        for (index, &node) in self.entries.iter().enumerate() {
            // The first entry is the root, which always exists.
            if let Some(node) = new(node)
                && entries.last() != Some(&node)
            {
                entries.push(node);
            }
            if index == self.position {
                position = entries.len() - 1;
            }
        }
        self.entries = entries;
        self.position = position;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::testing::{Dir, File, tree};

    #[test]
    fn moves_and_truncates() {
        let mut history = History::default();
        assert!(!history.go(NodeId::ROOT));
        assert!(!history.back());
        history.go(NodeId(1));
        history.go(NodeId(2));
        assert!(history.back());
        assert_eq!(history.current(), NodeId(1));
        assert!(history.can_forward());
        history.go(NodeId(3));
        assert!(!history.forward());
        assert!(history.back() && history.back());
        assert_eq!(history.current(), NodeId::ROOT);
    }

    #[test]
    fn prune_lands_on_surviving_ancestor() {
        let mut tree = tree(
            "C:\\",
            vec![Dir("a", vec![Dir("b", vec![Dir("c", vec![File("f", 1)])])])],
        );
        let (a, b, c) = (
            tree.find("C:\\a").unwrap(),
            tree.find("C:\\a\\b").unwrap(),
            tree.find("C:\\a\\b\\c").unwrap(),
        );
        let mut history = History::default();
        for node in [a, b, c] {
            history.go(node);
        }
        tree.remove(b);
        history.prune(&tree);
        assert_eq!(history.current(), a);
        assert!(!history.can_forward());
        assert!(history.back());
        assert_eq!(history.current(), NodeId::ROOT);
    }

    #[test]
    fn remap_follows_folders_and_drops_the_removed() {
        let mut tree = tree(
            "C:\\",
            vec![
                Dir("a", vec![File("f", 9)]),
                Dir("b", vec![]),
                Dir("c", vec![]),
            ],
        );
        let [a, b, c] = ["C:\\a", "C:\\b", "C:\\c"].map(|path| tree.find(path).unwrap());
        let mut history = History::default();
        for node in [c, b, c, a] {
            history.go(node);
        }
        assert!(history.back() && history.back());
        assert_eq!(history.current(), b);
        tree.remove(b);
        history.remap(&tree.insert_folder(a, "new", 0));
        let [a, c] = ["C:\\a", "C:\\c"].map(|path| tree.find(path).unwrap());
        assert_eq!(history.current(), c);
        assert!(history.forward());
        assert_eq!(history.current(), a);
        assert!(history.back() && history.back());
        assert_eq!(history.current(), NodeId::ROOT);
    }
}
