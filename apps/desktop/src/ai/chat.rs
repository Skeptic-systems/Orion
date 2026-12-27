//! The conversation with the DJ.

use super::client::{self, Turn};
use super::toon;
use crate::spotify::{self, client as web_api};
use chrono::Timelike;

const PROMPT: &str = include_str!("dj-prompt.md");
const WELCOME: &str = "Hey! I'm your AI DJ for Spotify. Tell me what kind of music you're in the \
                       mood for, or ask me to suggest something based on your recent listening \
                       history!";
const MAX_STEPS: usize = 5;

#[derive(Clone, Debug)]
pub struct Message {
    pub from_user: bool,
    pub text: String,
    pub at: chrono::DateTime<chrono::Local>,
    /// What the DJ did for this answer, for the chips below it.
    pub used: Vec<String>,
    welcome: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Chat {
    /// `None` until it is known whether a provider is set up.
    pub configured: Option<bool>,
    pub messages: Vec<Message>,
    pub loading: bool,
    pub error: Option<String>,
    run: u64,
}

store!(pub CHAT: Chat);

/// A fresh conversation, each time the view opens.
pub async fn open() {
    let run = CHAT.update(|chat| {
        *chat = Chat {
            run: chat.run + 1,
            ..Default::default()
        };
        chat.run
    });
    let configured = client::connection().await.is_some();
    CHAT.update(|chat| {
        if chat.run == run {
            chat.configured = Some(configured);
            if configured {
                chat.messages = vec![message(false, WELCOME.into(), true)];
            }
        }
    });
}

fn message(from_user: bool, text: String, welcome: bool) -> Message {
    Message {
        from_user,
        text,
        at: chrono::Local::now(),
        used: Vec::new(),
        welcome,
    }
}

async fn context() -> String {
    let now = chrono::Local::now();
    let time_of_day = match now.hour() {
        0..12 => "morning",
        12..17 => "afternoon",
        _ => "evening",
    };
    let mut parts = vec![
        "Provider: Spotify".to_string(),
        format!("Time: {time_of_day} ({})", now.format("%I:%M %p")),
    ];
    let (playing, recent) = tokio::join!(spotify::playback_state(), web_api::recently_played(15));
    if let Some(track) = playing.and_then(|playing| playing.track) {
        parts.push(format!(
            "Now playing: \"{}\" by {}",
            track.name,
            track.artist_line()
        ));
    }
    if let Ok(recent) = recent
        && !recent.is_empty()
    {
        let rows: Vec<[String; 2]> = recent
            .iter()
            .take(10)
            .map(|track| [track.name.clone(), track.artist_line()])
            .collect();
        parts.push(format!(
            "Recent tracks (TOON): {}",
            toon::table(["n", "a"], &rows)
        ));
    }
    format!("[User Context]\n{}\n[End Context]", parts.join("\n"))
}

pub async fn send(text: String) {
    let text = text.trim().to_string();
    if text.is_empty() || CHAT.read().loading {
        return;
    }
    let Some(connection) = client::connection().await else {
        CHAT.update(|chat| {
            chat.error =
                Some("No AI provider configured. Please add one in Settings > Connections.".into());
        });
        return;
    };
    let (run, mut turns) = CHAT.update(|chat| {
        let turns: Vec<Turn> = chat
            .messages
            .iter()
            .filter(|message| !message.welcome && !message.text.is_empty())
            .map(|message| Turn {
                from_user: message.from_user,
                text: message.text.clone(),
            })
            .collect();
        chat.messages.push(message(true, text.clone(), false));
        chat.loading = true;
        chat.error = None;
        (chat.run, turns)
    });
    turns.push(Turn {
        from_user: true,
        text: format!("{}\n\nUser message: {text}", context().await),
    });
    let answer = connection.generate(PROMPT, &turns, true, MAX_STEPS).await;
    CHAT.update(|chat| {
        if chat.run != run {
            return;
        }
        chat.loading = false;
        match answer {
            Ok(answer) => {
                chat.messages.push(Message {
                    used: answer.used,
                    ..message(false, answer.text, false)
                });
            }
            Err(error) => chat.error = Some(error),
        }
    });
}
