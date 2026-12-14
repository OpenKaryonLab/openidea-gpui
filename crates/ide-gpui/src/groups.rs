//! The editor area as a tree of tab groups (the web's panes): a leaf is a group id, a split lays its children out in a row or a column.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Row,
    Column,
}

impl Dir {
    pub fn flipped(self) -> Self {
        match self {
            Dir::Row => Dir::Column,
            Dir::Column => Dir::Row,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Leaf(usize),
    Split(Dir, Vec<Node>),
}

impl Node {
    /// Group ids in visual order.
    pub fn leaves(&self) -> Vec<usize> {
        match self {
            Node::Leaf(id) => vec![*id],
            Node::Split(_, kids) => kids.iter().flat_map(Node::leaves).collect(),
        }
    }

    /// Puts `new` after group `at`, in a split of direction `dir`.
    pub fn split(&mut self, at: usize, dir: Dir, new: usize) -> bool {
        self.split_side(at, dir, new, false)
    }

    /// Like [`Node::split`]; `before` puts `new` in front of `at`.
    pub fn split_side(&mut self, at: usize, dir: Dir, new: usize, before: bool) -> bool {
        match self {
            Node::Leaf(id) if *id == at => {
                let kids =
                    if before { vec![Node::Leaf(new), Node::Leaf(at)] } else { vec![Node::Leaf(at), Node::Leaf(new)] };
                *self = Node::Split(dir, kids);
                true
            }
            Node::Leaf(_) => false,
            Node::Split(d, kids) => {
                if *d == dir
                    && let Some(i) = kids.iter().position(|k| *k == Node::Leaf(at))
                {
                    kids.insert(i + usize::from(!before), Node::Leaf(new));
                    return true;
                }
                kids.iter_mut().any(|k| k.split_side(at, dir, new, before))
            }
        }
    }

    /// Drops group `id`; a split left with one child becomes that child. `None` when nothing is left.
    pub fn remove(self, id: usize) -> Option<Node> {
        match self {
            Node::Leaf(i) => (i != id).then_some(Node::Leaf(i)),
            Node::Split(dir, kids) => {
                let mut kids: Vec<Node> = kids.into_iter().filter_map(|k| k.remove(id)).collect();
                match kids.len() {
                    0 => None,
                    1 => kids.pop(),
                    _ => Some(Node::Split(dir, kids)),
                }
            }
        }
    }

    /// Turns the split that holds group `id` the other way round.
    pub fn flip(&mut self, id: usize) -> bool {
        let Node::Split(dir, kids) = self else { return false };
        if kids.contains(&Node::Leaf(id)) {
            *dir = dir.flipped();
            return true;
        }
        kids.iter_mut().any(|k| k.flip(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_nests_by_direction_and_remove_collapses() {
        let mut n = Node::Leaf(0);
        assert!(n.split(0, Dir::Row, 1));
        assert!(n.split(1, Dir::Row, 2));
        assert_eq!(n, Node::Split(Dir::Row, vec![Node::Leaf(0), Node::Leaf(1), Node::Leaf(2)]));
        assert!(n.split(1, Dir::Column, 3));
        assert_eq!(n.leaves(), [0, 1, 3, 2]);
        let n = n.remove(3).unwrap();
        assert_eq!(n, Node::Split(Dir::Row, vec![Node::Leaf(0), Node::Leaf(1), Node::Leaf(2)]));
        let n = n.remove(0).unwrap().remove(2).unwrap();
        assert_eq!(n, Node::Leaf(1));
        assert_eq!(n.remove(1), None);
    }

    #[test]
    fn flip_turns_the_parent() {
        let mut n = Node::Leaf(0);
        n.split(0, Dir::Row, 1);
        assert!(n.flip(1));
        assert_eq!(n, Node::Split(Dir::Column, vec![Node::Leaf(0), Node::Leaf(1)]));
    }
}
