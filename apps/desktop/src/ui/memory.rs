//! What the main window remembers between runs beside the settings.

use crate::cache;
use serde::{Deserialize, Serialize};

const FILE: &str = "ui";
const SEARCHES: usize = 8;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    searches: Vec<String>,
    own_playlists_only: bool,
}

store!(MEMORY: Memory = cache::load(FILE));

fn change(change: impl FnOnce(&mut Memory)) {
    MEMORY.update(change);
    cache::save(FILE, &*MEMORY.read());
}

pub fn searches() -> Vec<String> {
    MEMORY.read().searches.clone()
}

fn remember(searches: &mut Vec<String>, term: &str) {
    searches.retain(|known| known != term);
    searches.insert(0, term.to_string());
    searches.truncate(SEARCHES);
}

pub fn remember_search(term: &str) {
    let term = term.trim();
    if !term.is_empty() {
        change(|memory| remember(&mut memory.searches, term));
    }
}

pub fn forget_search(term: &str) {
    change(|memory| memory.searches.retain(|known| known != term));
}

pub fn own_playlists_only() -> bool {
    MEMORY.read().own_playlists_only
}

pub fn set_own_playlists_only(only: bool) {
    change(|memory| memory.own_playlists_only = only);
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_repeated_search_moves_to_the_top() {
        let mut searches: Vec<String> = (0..8).map(|n| n.to_string()).collect();
        super::remember(&mut searches, "5");
        assert_eq!(searches.join(""), "50123467");
        super::remember(&mut searches, "new");
        assert_eq!(searches.len(), 8);
        assert_eq!(searches[0], "new");
    }
}
