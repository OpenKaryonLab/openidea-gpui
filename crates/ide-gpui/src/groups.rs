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

    /// The group next to `id` in direction `dir` (`forward`: right or down), `None` at the edge.
    pub fn adjacent(&self, id: usize, dir: Dir, forward: bool) -> Option<usize> {
        let Node::Split(d, kids) = self else { return None };
        let at = kids.iter().position(|k| k.leaves().contains(&id))?;
        kids[at].adjacent(id, dir, forward).or_else(|| {
            let next = if forward { at + 1 } else { at.checked_sub(1)? };
            (*d == dir).then(|| kids.get(next)).flatten().map(|k| k.near(dir, forward))
        })
    }

    /// The group a move in direction `dir` enters first.
    fn near(&self, dir: Dir, forward: bool) -> usize {
        match self {
            Node::Leaf(id) => *id,
            Node::Split(d, kids) => {
                let last = *d == dir && !forward;
                kids[if last { kids.len() - 1 } else { 0 }].near(dir, forward)
            }
        }
    }

    /// The children of the split that holds group `id`, and its place among them.
    fn siblings(&mut self, id: usize) -> Option<(&mut Vec<Node>, usize)> {
        let Node::Split(_, kids) = self else { return None };
        match kids.iter().position(|k| *k == Node::Leaf(id)) {
            Some(at) => Some((kids, at)),
            None => kids.iter_mut().find_map(|k| k.siblings(id)),
        }
    }

    /// Swaps group `id` with the next one of its split, or the previous one when it is the last.
    pub fn swap(&mut self, id: usize) -> bool {
        let Some((kids, at)) = self.siblings(id) else { return false };
        let other = if at + 1 < kids.len() { at + 1 } else { at - 1 };
        kids.swap(at, other);
        true
    }

    /// Moves every part of the split that holds group `id` one place on (or back), wrapping.
    pub fn rotate(&mut self, id: usize, forward: bool) -> bool {
        let Some((kids, _)) = self.siblings(id) else { return false };
        if forward {
            kids.rotate_right(1)
        } else {
            kids.rotate_left(1)
        }
        true
    }

    /// Moves group `id` to a side of the whole area.
    pub fn move_to_edge(&mut self, id: usize, dir: Dir, before: bool) -> bool {
        if !matches!(self, Node::Split(..)) {
            return false;
        }
        let Some(rest) = self.clone().remove(id) else { return false };
        let (d, mut kids) = match rest {
            Node::Split(d, kids) if d == dir => (d, kids),
            rest => (dir, vec![rest]),
        };
        kids.insert(if before { 0 } else { kids.len() }, Node::Leaf(id));
        *self = Node::Split(d, kids);
        true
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
    fn groups_are_found_and_moved_by_direction() {
        // 0 | (1 over 2)
        let mut n = Node::Leaf(0);
        n.split(0, Dir::Row, 1);
        n.split(1, Dir::Column, 2);
        assert_eq!(n.adjacent(0, Dir::Row, true), Some(1));
        assert_eq!(n.adjacent(2, Dir::Row, false), Some(0));
        assert_eq!(n.adjacent(2, Dir::Column, false), Some(1));
        assert_eq!(n.adjacent(2, Dir::Column, true), None);
        assert_eq!(n.adjacent(0, Dir::Column, true), None);
        assert!(n.swap(2));
        assert_eq!(n.leaves(), [0, 2, 1]);
        assert!(n.rotate(0, true));
        assert_eq!(n.leaves(), [2, 1, 0]);
        assert!(n.move_to_edge(1, Dir::Column, false));
        let row = Node::Split(Dir::Row, vec![Node::Leaf(2), Node::Leaf(0)]);
        assert_eq!(n, Node::Split(Dir::Column, vec![row, Node::Leaf(1)]));
        assert!(!Node::Leaf(0).swap(0));
    }

    #[test]
    fn flip_turns_the_parent() {
        let mut n = Node::Leaf(0);
        n.split(0, Dir::Row, 1);
        assert!(n.flip(1));
        assert_eq!(n, Node::Split(Dir::Column, vec![Node::Leaf(0), Node::Leaf(1)]));
    }
}
