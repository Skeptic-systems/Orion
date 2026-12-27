//! What the DJ can do.

use super::{queue, toon};
use crate::model::Track;
use crate::session::{self, Command};
use crate::spotify::{self, client};
use serde_json::{Value, json};

pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub schema: Value,
}

pub fn all() -> Vec<Tool> {
    let object = |properties: Value, required: &[&str]| json!({ "type": "object", "properties": properties, "required": required });
    vec![
        Tool {
            name: "getCurrentTrack",
            description: "Get the currently playing track",
            schema: object(json!({}), &[]),
        },
        Tool {
            name: "getRecentlyPlayed",
            description: "Get the user's recently played tracks. Returns TOON format: \
                          n=name, a=artists, u=uri",
            schema: object(
                json!({ "limit": { "type": "integer", "minimum": 1, "maximum": 50,
                    "description": "Number of tracks to retrieve (1-50), 10 by default" } }),
                &[],
            ),
        },
        Tool {
            name: "searchTracks",
            description: "Search for tracks by name, artist, or query. Returns TOON format: \
                          n=name, a=artists, u=uri",
            schema: object(
                json!({
                    "query": { "type": "string", "description":
                        "Search query for finding tracks (e.g. 'upbeat pop' or 'artist name')" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20,
                        "description": "Number of results to return (1-20), 5 by default" },
                }),
                &["query"],
            ),
        },
        Tool {
            name: "playTrack",
            description: "Play a specific track using its URI",
            schema: object(
                json!({ "trackUri": { "type": "string",
                    "description": "Track URI (spotify:track:ID format)" } }),
                &["trackUri"],
            ),
        },
        Tool {
            name: "startAIQueueWithMood",
            description: "Start the AI Queue to continuously play music based on a specific \
                          mood, genre, or user request. Use this when the user wants continuous \
                          music playback with a specific vibe (e.g., 'lofi for work', 'energetic \
                          workout music', 'calm evening vibes'). The queue will automatically \
                          generate and play tracks matching the mood.",
            schema: object(
                json!({ "mood": { "type": "string", "description":
                    "The mood, genre, or context for the music queue (e.g., 'relaxing lofi \
                     beats for focus', 'upbeat pop for working out', 'chill jazz for evening')" } }),
                &["mood"],
            ),
        },
        Tool {
            name: "stopAIQueuePlayback",
            description: "Stop the AI Queue if it's currently running",
            schema: object(json!({}), &[]),
        },
        Tool {
            name: "getAIQueueStatus",
            description: "Check if the AI Queue is currently active and get its status",
            schema: object(json!({}), &[]),
        },
    ]
}

pub fn encode(tracks: &[Track]) -> String {
    let rows: Vec<[String; 3]> = tracks
        .iter()
        .map(|track| [track.name.clone(), track.artist_line(), track.uri.clone()])
        .collect();
    toon::table(["n", "a", "u"], &rows)
}

/// A tool never fails the conversation: the model is told what went wrong.
pub async fn run(name: &str, input: &Value) -> Value {
    execute(name, input)
        .await
        .unwrap_or_else(|message| json!({ "success": false, "message": message }))
}

fn track_list(tracks: &[Track], none: String) -> Result<Value, String> {
    if tracks.is_empty() {
        return Err(none);
    }
    Ok(json!({ "success": true, "tracks": encode(tracks), "count": tracks.len() }))
}

async fn execute(name: &str, input: &Value) -> Result<Value, String> {
    let text = |key: &str| {
        input[key]
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| format!("\"{key}\" is missing"))
    };
    let limit = |default: u64, max: u64| {
        input["limit"]
            .as_f64()
            .map_or(default, |limit| limit as u64)
            .clamp(1, max) as usize
    };
    match name {
        "getCurrentTrack" => {
            let playback = spotify::playback_state()
                .await
                .ok_or("No track is currently playing")?;
            let track = playback.track.ok_or("No track is currently playing")?;
            Ok(json!({
                "success": true,
                "track": format!("\"{}\" by {}", track.name, track.artist_line()),
                "trackId": track.id,
                "isPlaying": playback.is_playing,
                "progressMs": playback.progress_ms,
                "durationMs": track.duration_ms,
                "provider": track.provider,
            }))
        }
        "getRecentlyPlayed" => {
            let tracks = client::recently_played(limit(10, 50))
                .await
                .map_err(|error| format!("Could not get recent tracks: {error}"))?;
            track_list(&tracks, "No recently played tracks found".into())
        }
        "searchTracks" => {
            let query = text("query")?;
            let tracks = client::search_tracks(query, limit(5, 20))
                .await
                .map_err(|error| format!("Search failed: {error}"))?;
            track_list(&tracks, format!("No tracks found for \"{query}\""))
        }
        "playTrack" => {
            let uri = text("trackUri")?;
            if !uri.starts_with("spotify:track:") {
                return Err("Could not play track: not a Spotify track URI".into());
            }
            // A playlist of Orion's own would otherwise keep playing over it.
            if session::owns_playback() {
                session::run(Command::Stop).await?;
            }
            spotify::play_track(uri, 0)
                .await
                .map_err(|error| format!("Could not play track: {error}"))?;
            Ok(json!({ "success": true, "message": format!("Now playing track: {uri}") }))
        }
        "startAIQueueWithMood" => {
            let mood = text("mood")?;
            if queue::is_active() {
                return Err(
                    "AI Queue is already active. Stop it first if you want to change \
                            the mood."
                        .into(),
                );
            }
            queue::start(Some(mood.into()))
                .await
                .map_err(|error| format!("Failed to start AI Queue: {error}"))?;
            Ok(json!({ "success": true, "message": format!(
                "AI Queue started with mood: \"{mood}\". Music will play continuously based on \
                 this vibe."
            ) }))
        }
        "stopAIQueuePlayback" => {
            if !queue::is_active() {
                return Err("AI Queue is not currently active".into());
            }
            queue::stop();
            Ok(json!({ "success": true, "message": "AI Queue stopped" }))
        }
        "getAIQueueStatus" => {
            let state = queue::QUEUE.get();
            let next = state.tracks.get(state.current + 1);
            Ok(json!({
                "success": true,
                "isActive": state.active,
                "isLoading": state.loading,
                "queueLength": state.tracks.len(),
                "remaining": state.tracks.len().saturating_sub(state.current + 1),
                "nextTrack": next.map(|track| format!("{} - {}", track.name, track.artists)),
                "provider": "spotify",
            }))
        }
        other => Err(format!("There is no tool called {other}")),
    }
}
