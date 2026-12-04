//! Signed-in, fail-closed reads and writes for private smart playlist mirrors.

use std::collections::HashSet;

use anyhow::Context;
use serde_json::{Value, json};

use super::{SAVED_PLAYLISTS, arr, confirm_playlist_deleted, grid_continuation_items, grid_next, header, parse_playlist, playlist_continuation};
use crate::backend::Collection;
use crate::smart_mirror::{MirrorRemote, WriteCheck};
use crate::ytmapi::{Api, ApiError, logged_out};

pub(crate) struct Remote<'a> {
    pub api: &'a Api,
    pub epoch: u64,
}

impl Remote<'_> {
    async fn call(&self, endpoint: &str, body: Value) -> anyhow::Result<Value> {
        let v = self.api.call_at(self.epoch, endpoint, body, false).await?;
        anyhow::ensure!(!logged_out(&v), "mirror request returned signed out");
        Ok(v)
    }

    async fn write(&self, endpoint: &str, body: Value, check: &WriteCheck<'_>) -> anyhow::Result<Value> {
        let v = self.api.call_at_checked(self.epoch, endpoint, body, false, check).await?;
        anyhow::ensure!(!logged_out(&v), "mirror request returned signed out");
        Ok(v)
    }

    pub async fn scope(&self) -> anyhow::Result<(String, String)> {
        let session = self.api.account().context("signed out")?;
        let v = self.api.call_at(self.epoch, "account/accounts_list", json!({}), true).await?;
        fn selected_account(v: &Value) -> Option<&str> {
            if let Some(item) = v.get("accountItem") {
                if item["isSelected"].as_bool() != Some(true) {
                    return None;
                }
                return arr(&item["serviceEndpoint"]["selectActiveIdentityEndpoint"]["supportedTokens"])
                    .iter()
                    .filter_map(|t| t["datasyncIdToken"]["datasyncIdToken"].as_str())
                    .find_map(|t| t.strip_suffix("||").filter(|id| !id.is_empty()));
            }
            match v {
                Value::Array(a) => a.iter().find_map(selected_account),
                Value::Object(m) => m.values().find_map(selected_account),
                _ => None,
            }
        }
        anyhow::ensure!(!logged_out(&v) && self.api.epoch() == self.epoch, "account changed");
        Ok((selected_account(&v).context("no verified Google account identity")?.to_owned(), session.channel().unwrap_or_default().to_owned()))
    }

}

impl MirrorRemote for Remote<'_> {
    async fn playlist_ids(&self) -> anyhow::Result<Vec<String>> {
        let v = self.call("browse", json!({"continuation": SAVED_PLAYLISTS})).await?;
        let sections = v["continuationContents"]["sectionListContinuation"]["contents"].as_array().context("missing playlist library")?;
        let grid = sections.iter().find_map(|s| s.get("gridRenderer")).context("missing playlist library grid")?;
        let mut ids = library_ids(grid["items"].as_array().context("missing playlist library entries")?).collect::<Vec<_>>();
        let mut token = grid_next(grid);
        let mut seen = HashSet::new();
        while let Some(t) = token {
            anyhow::ensure!(seen.insert(t.clone()), "repeated playlist library page");
            let v = self.call("browse", json!({"continuation": t})).await?;
            let (items, next) = grid_continuation_items(&v).context("missing playlist library page")?;
            ids.extend(library_ids(items));
            token = next;
        }
        Ok(ids)
    }

    async fn inspect(&self, id: &str) -> anyhow::Result<Inspection> {
        let v = match self.call("browse", json!({"browseId": format!("VL{id}")})).await {
            Ok(v) => v,
            Err(e) if e.downcast_ref::<ApiError>().is_some_and(|e| matches!(e.status, 404 | 410)) => return Ok(Inspection::Missing),
            Err(e) => return Err(e),
        };
        if v["error"]["status"] == "NOT_FOUND" {
            return Ok(Inspection::Missing);
        }
        let two = &v["contents"]["twoColumnBrowseResultsRenderer"];
        if header(two).is_none() {
            // A generic error alert can mean private or temporarily unreadable.
            // Treat only an explicit not-found response as proof of absence.
            if arr(&v["alerts"]).iter().any(|a| a["alertRenderer"]["type"] == "ERROR") {
                return Ok(Inspection::Unavailable);
            }
            anyhow::bail!("unrecognized playlist response");
        }
        let (playlist, token) = parse_playlist(&v, id).context("missing playlist header")?;
        Ok(Inspection::Found(Box::new(playlist), token))
    }

    async fn entries(&self, playlist: Collection, mut token: Option<String>) -> anyhow::Result<Vec<(String, Option<String>)>> {
        let mut rows: Vec<_> = playlist.tracks.into_iter().map(|t| t.id).zip(playlist.set_ids).collect();
        let mut seen = HashSet::new();
        while let Some(t) = token {
            anyhow::ensure!(seen.insert(t.clone()), "repeated mirror playlist page");
            let v = self.call("browse", json!({"continuation": t})).await?;
            anyhow::ensure!(v["onResponseReceivedActions"][0]["appendContinuationItemsAction"]["continuationItems"].is_array()
                || v["continuationContents"]["musicPlaylistShelfContinuation"]["contents"].is_array()
                || v["continuationContents"]["musicShelfContinuation"]["contents"].is_array(), "missing mirror playlist page");
            let (tracks, ids, next) = playlist_continuation(&v);
            rows.extend(tracks.into_iter().map(|t| t.id).zip(ids));
            token = next;
        }
        Ok(rows)
    }

    async fn create(&self, title: &str, marker: &str, check: &WriteCheck<'_>) -> anyhow::Result<String> {
        let v = self.write("playlist/create", json!({"title": title, "description": marker, "privacyStatus": "PRIVATE"}), check).await?;
        v["playlistId"].as_str().filter(|p| p.starts_with("PL")).map(str::to_owned).context("mirror create not confirmed")
    }

    async fn edit(&self, id: &str, description: &str, new_title: Option<&str>, gone: &[(String, String)], new: &[String], check: &WriteCheck<'_>) -> anyhow::Result<()> {
        let mut actions: Vec<Value> = gone.iter().map(|(video, set)| json!({
            "action": "ACTION_REMOVE_VIDEO", "removedVideoId": video, "setVideoId": set,
        })).collect();
        actions.extend(new.iter().map(|v| json!({"action": "ACTION_ADD_VIDEO", "addedVideoId": v, "dedupeOption": "DEDUPE_OPTION_DROP_DUPLICATE"})));
        if let Some(title) = new_title {
            actions.push(json!({"action": "ACTION_SET_PLAYLIST_NAME", "playlistName": title}));
            actions.push(json!({"action": "ACTION_SET_PLAYLIST_DESCRIPTION", "playlistDescription": description}));
        }
        if !actions.is_empty() {
            let v = self.write("browse/edit_playlist", json!({"playlistId": id, "actions": actions}), check).await?;
            anyhow::ensure!(v["status"].as_str().is_some_and(|s| s.contains("SUCCEEDED")), "mirror edit not confirmed");
        }
        Ok(())
    }

    async fn delete(&self, id: &str) -> anyhow::Result<()> {
        let response = self.call("playlist/delete", json!({"playlistId": id})).await?;
        confirm_playlist_deleted(&response, id)
    }
}

// Read IDs directly: marker discovery doesn't depend on localized card metadata.
fn library_ids(items: &[Value]) -> impl Iterator<Item = String> {
    items.iter().filter_map(|item| {
        let nav = &item["musicTwoRowItemRenderer"]["navigationEndpoint"];
        let id = nav["browseEndpoint"]["browseId"].as_str().or_else(|| nav["watchPlaylistEndpoint"]["playlistId"].as_str())?;
        let id = id.strip_prefix("VL").unwrap_or(id);
        id.starts_with("PL").then(|| id.to_owned())
    })
}

pub(crate) enum Inspection {
    Found(Box<Collection>, Option<String>),
    Missing,
    Unavailable,
}
