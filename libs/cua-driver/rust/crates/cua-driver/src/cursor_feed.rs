// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! The daemon end of the read-only cursor feed ([`cursor_overlay::feed`]).
//!
//! A `cursor_feed` request turns its connection into a stream of event
//! lines, one JSON object per line after the acknowledgement, until the
//! client closes it. The connection can only receive: anything the client
//! writes afterwards is ignored, so it can never carry a tool call, and it
//! names no session. The MCP proxy relays the lines as
//! `notifications/cua/cursor` to an MCP client that asked with
//! `cua/watchCursors`.

use std::sync::Arc;

use cua_driver_core::daemon::DaemonResponse;
use tokio::io::{AsyncBufRead, AsyncWrite, AsyncWriteExt as _};

/// Event lines a client may fall behind by before the feed drops it.
const BACKLOG: usize = 1024;

/// `EX_UNAVAILABLE`: this daemon has no cursor feed (no overlay runs here).
const UNAVAILABLE: i32 = 69;

/// Stream cursor events on this connection until either side closes it.
pub(crate) async fn serve<R, W>(mut lines: tokio::io::Lines<R>, mut writer: W)
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (events_tx, mut events) = tokio::sync::mpsc::channel::<Arc<str>>(BACKLOG);
    let subscribed = cursor_overlay::feed::subscribe(Box::new(move |line: &str| {
        events_tx.try_send(Arc::from(line)).is_ok()
    }));
    let acknowledgement = if subscribed {
        DaemonResponse::ok(serde_json::json!({
            "cursor_feed": cursor_overlay::feed::FEED_VERSION,
        }))
    } else {
        DaemonResponse::err(
            "cursor_feed_unavailable: this driver runs no agent-cursor overlay",
            UNAVAILABLE,
        )
    };
    let acknowledgement = serde_json::to_string(&acknowledgement).unwrap_or_default();
    if write_line(&mut writer, &acknowledgement).await.is_err() || !subscribed {
        return;
    }
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                // Nothing the client says changes the feed.
                Ok(Some(_)) => continue,
                Ok(None) | Err(_) => return,
            },
            event = events.recv() => match event {
                Some(event) => {
                    if write_line(&mut writer, &event).await.is_err() {
                        return;
                    }
                }
                // Dropped for falling behind, or the feed stopped.
                None => return,
            },
        }
    }
}

async fn write_line<W: AsyncWrite + Unpin>(writer: &mut W, line: &str) -> std::io::Result<()> {
    writer.write_all(line.as_bytes()).await?;
    writer.write_all(b"\n").await?;
    writer.flush().await
}
