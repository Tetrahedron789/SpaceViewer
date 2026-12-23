//! Back/forward history of zoomed folders.

use std::collections::HashMap;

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

    /// Notes where all entries are, along with `other` nodes, before `folder` is read again.
    pub fn trail(&self, tree: &Tree, folder: NodeId, other: Option<NodeId>) -> Trail {
        let mut paths = HashMap::new();
        for &node in self.entries.iter().chain(&other) {
            let chain: Vec<_> = std::iter::successors(Some(node), |&node| tree.parent(node))
                .take_while(|&node| node != folder)
                .collect();
            // Everything else keeps its number.
            let beneath = chain
                .last()
                .is_some_and(|&top| tree.parent(top) == Some(folder));
            if beneath && !tree.is_removed(node) {
                paths.insert(node, chain.iter().map(|&node| tree.path(node)).collect());
            }
        }
        Trail(paths)
    }

    /// Returns to the same places, or as close as possible, once the folder has been read.
    pub fn follow(&mut self, trail: &Trail, tree: &Tree) {
        self.map(|node| {
            let closest = trail.0.get(&node).and_then(|paths| {
                let mut found = paths.iter().filter_map(|path| tree.find(path));
                found.find(|&node| tree.is_dir(node))
            });
            // Otherwise pruning finds the folder that has been read.
            Some(closest.unwrap_or(node))
        });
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

/// The paths of nodes and of the folders around them, innermost first.
pub struct Trail(HashMap<NodeId, Vec<String>>);

impl Trail {
    /// The node that is now where `node` was.
    pub fn find(&self, tree: &Tree, node: NodeId) -> Option<NodeId> {
        match self.0.get(&node) {
            Some(paths) => tree.find(&paths[0]),
            None => Some(node).filter(|&node| !tree.is_removed(node)),
        }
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

    #[test]
    fn follows_a_folder_that_is_read_again() {
        let videos = |items| Dir("Users", vec![Dir("me", vec![Dir("Videos", items)])]);
        let mut whole = tree(
            "C:\\",
            vec![Dir("Other", vec![]), videos(vec![File("a", 5)])],
        );
        let find = |tree: &Tree, path: &str| tree.find(path).unwrap();
        let users = find(&whole, r"C:\Users");
        let mut history = History::default();
        history.go(find(&whole, r"C:\Other"));
        history.go(users);
        history.go(find(&whole, r"C:\Users\me\Videos"));
        let file = find(&whole, r"C:\Users\me\Videos\a");

        let trail = history.trail(&whole, users, Some(file));
        let same = vec![Dir(
            "me",
            vec![File("new", 1), Dir("Videos", vec![File("a", 6)])],
        )];
        whole.graft(users, &tree(r"C:\Users", same));
        history.follow(&trail, &whole);
        history.prune(&whole);
        assert_eq!(whole.path(history.current()), r"C:\Users\me\Videos");
        let now = trail.find(&whole, file).unwrap();
        assert_ne!(now, file);
        assert_eq!(whole.path(now), r"C:\Users\me\Videos\a");
        assert!(history.back() && history.back());
        assert_eq!(whole.path(history.current()), r"C:\Other");
        assert!(history.forward() && history.forward());

        // Without its folder, the view moves up no further than it must.
        let trail = history.trail(&whole, users, Some(now));
        whole.graft(
            users,
            &tree(r"C:\Users", vec![Dir("me", vec![File("Videos", 1)])]),
        );
        history.follow(&trail, &whole);
        history.prune(&whole);
        assert_eq!(whole.path(history.current()), r"C:\Users\me");
        assert_eq!(trail.find(&whole, now), None);

        let trail = history.trail(&whole, users, None);
        whole.graft(users, &tree(r"C:\Users", vec![]));
        history.follow(&trail, &whole);
        history.prune(&whole);
        assert_eq!(whole.path(history.current()), r"C:\Users");
    }
}
