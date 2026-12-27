//! Searching any of the sources, a page at a time, and browsing Jellyfin.

use crate::backend::{jellyfin, music_video, soundcloud};
use crate::host::{self, AppHandle};
use crate::model::{Provider, Track};
use crate::spotify::client;
use serde::Deserialize;
use serde_json::Value;

/// What the source needs to fetch the next page: YouTube continues by token,
/// SoundCloud and Jellyfin by offset. Spotify answers in one page.
#[derive(Clone, Debug, PartialEq)]
pub enum Cursor {
    Token(String),
    At(usize),
}

#[derive(Clone, Debug, Default)]
pub struct Page {
    pub tracks: Vec<Track>,
    pub next: Option<Cursor>,
}

fn tracks(answer: &Value) -> Vec<Track> {
    answer["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|track| Track::deserialize(track).ok())
        .collect()
}

pub async fn page(source: Provider, query: &str, cursor: Option<Cursor>) -> Result<Page, String> {
    let at = match &cursor {
        Some(Cursor::At(at)) => *at,
        _ => 0,
    };
    let query = query.to_string();
    Ok(match source {
        Provider::Spotify => Page {
            tracks: client::search_tracks(&query, 30).await?,
            next: None,
        },
        Provider::Youtube => {
            let token = match cursor {
                Some(Cursor::Token(token)) => Some(token),
                _ => None,
            };
            let answer = music_video::search_youtube(AppHandle, query, token).await?;
            let next = answer["continuation"]
                .as_str()
                .map(|token| Cursor::Token(token.into()));
            Page {
                tracks: tracks(&answer),
                next,
            }
        }
        Provider::Soundcloud => {
            let answer = soundcloud::search_soundcloud(AppHandle, query, Some(at as _)).await?;
            let more = answer["hasMore"].as_bool() == Some(true);
            Page {
                tracks: tracks(&answer),
                next: more.then_some(Cursor::At(at + 1)),
            }
        }
        Provider::Jellyfin => {
            let answer = jellyfin::search_jellyfin(query, Some(at)).await?;
            let more = answer["hasMore"].as_bool() == Some(true);
            let tracks = tracks(&answer);
            Page {
                next: more.then_some(Cursor::At(at + tracks.len())),
                tracks,
            }
        }
    })
}

/// An album or a playlist on the user's Jellyfin server.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Collection {
    pub id: String,
    pub name: String,
    pub kind: String,
    /// The album artists. Empty when the files carry no tags.
    pub subtitle: String,
    pub track_count: usize,
    pub image: String,
}

impl Collection {
    pub fn about(&self) -> String {
        if self.subtitle.is_empty() {
            format!("{} tracks", self.track_count)
        } else {
            self.subtitle.clone()
        }
    }
}

pub async fn collections(albums: bool) -> Result<Vec<Collection>, String> {
    let answer = if albums {
        jellyfin::jellyfin_albums(None).await?
    } else {
        jellyfin::jellyfin_playlists().await?
    };
    Ok(answer["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| Collection::deserialize(item).ok())
        .collect())
}

pub async fn collection_tracks(collection: &Collection) -> Result<Vec<Track>, String> {
    let id = collection.id.clone();
    let answer = if collection.kind == "album" {
        jellyfin::jellyfin_album_tracks(id).await?
    } else {
        jellyfin::jellyfin_playlist_tracks(id, None).await?
    };
    Ok(tracks(&answer))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Connections {
    pub youtube: bool,
    pub soundcloud: bool,
    pub jellyfin: Option<Server>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Server {
    pub address: String,
    pub user: String,
}

// Which sources an account is connected to.
store!(pub CONNECTIONS: Connections);

pub fn set_jellyfin(status: jellyfin::JellyfinStatus) {
    let server = status.connected.then(|| Server {
        address: status.server.unwrap_or_default(),
        user: status.user_name.unwrap_or_default(),
    });
    CONNECTIONS.update(|connections| connections.jellyfin = server);
}

pub fn start() {
    host::listen("youtube-web-sign-in", |status| {
        let signed_in = status["signedIn"].as_bool() == Some(true);
        CONNECTIONS.update(|connections| connections.youtube = signed_in);
    });
    host::listen("soundcloud-sign-in", |status| {
        let signed_in = status["signedIn"].as_bool() == Some(true);
        CONNECTIONS.update(|connections| connections.soundcloud = signed_in);
    });
    host::spawn(async {
        set_jellyfin(jellyfin::jellyfin_status().await);
    });
    host::spawn(async {
        let signed_in = music_video::youtube_web_status(AppHandle).await.signed_in;
        CONNECTIONS.update(|connections| connections.youtube |= signed_in);
    });
    host::spawn(async {
        let signed_in = soundcloud::soundcloud_status(AppHandle).await.signed_in;
        CONNECTIONS.update(|connections| connections.soundcloud |= signed_in);
    });
}
