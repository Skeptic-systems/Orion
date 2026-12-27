//! Who the listener plays most.

use crate::spotify::client;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub struct ArtistShare {
    pub name: String,
    pub plays: usize,
    /// 0 to 1, of all plays sampled.
    pub share: f32,
}

const SAMPLE: usize = 50;
const TOP: usize = 5;

/// Counted over recent and most played songs. Genres would be the more
/// interesting cut, but Spotify no longer hands them out.
pub async fn top_artists() -> Vec<ArtistShare> {
    let (top, recent) = tokio::join!(
        client::top_tracks("medium_term", SAMPLE),
        client::recently_played(SAMPLE)
    );
    // Only the lead artist counts: crediting every feature would let crowded
    // collaborations outrank an artist the listener actually plays.
    let leads = [top, recent].into_iter().flatten().flatten().map(|track| {
        track
            .artists
            .into_iter()
            .next()
            .map(|artist| artist.name)
            .unwrap_or_default()
    });
    rank(leads)
}

fn rank(leads: impl Iterator<Item = String>) -> Vec<ArtistShare> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut total = 0;
    for lead in leads {
        total += 1;
        if !lead.is_empty() {
            *counts.entry(lead).or_default() += 1;
        }
    }
    let mut ranked: Vec<(String, usize)> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked
        .into_iter()
        .take(TOP)
        .map(|(name, plays)| ArtistShare {
            name,
            plays,
            share: plays as f32 / total as f32,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_most_played_come_first() {
        let ranked = super::rank(["b", "a", "b", ""].into_iter().map(String::from));
        let names: Vec<_> = ranked.iter().map(|artist| artist.name.as_str()).collect();
        assert_eq!(names, ["b", "a"]);
        assert_eq!(ranked[0].share, 0.5);
    }
}
