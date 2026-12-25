//! Minimal YouTube Music (InnerTube) client.
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const ORIGIN: &str = "https://music.youtube.com";
pub const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const MAX_PAGES: usize = 100;

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub secs: u32,
}

#[derive(Clone, Debug)]
pub struct Playlist {
    pub id: String,
    pub name: String,
}

/// One row of the home page: collections to open, and loose songs.
#[derive(Clone, Debug)]
pub struct Shelf {
    pub title: String,
    pub lists: Vec<Playlist>,
    pub songs: Vec<Track>,
}

pub struct Yt {
    agent: ureq::Agent,
    cookie: Option<String>,
    key: String,
    version: String,
}

impl Yt {
    pub fn new(cookie: Option<String>) -> Result<Self> {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(20))
            .user_agent(UA)
            .build();
        let mut req = agent.get(ORIGIN).set("Accept-Language", "en");
        // SOCS skips the EU consent page for anonymous visitors.
        req = req.set("Cookie", cookie.as_deref().unwrap_or("SOCS=CAI"));
        let home = req.call()?.into_string()?;
        crate::stats::downloaded(home.len());
        let key = between(&home, "\"INNERTUBE_API_KEY\":\"", "\"")
            .ok_or_else(|| anyhow!("YouTube Music sent an unexpected page (no API key)"))?;
        let version = between(&home, "\"INNERTUBE_CLIENT_VERSION\":\"", "\"")
            .unwrap_or_else(|| "1.20261213.16.00".into());
        Ok(Self { agent, cookie, key, version })
    }

    fn post(&self, route: &str, mut body: Value, query: &str) -> Result<Value> {
        body["context"] = json!({"client": {"clientName": "WEB_REMIX", "clientVersion": self.version, "hl": "en"}});
        let url = format!("{ORIGIN}/youtubei/v1/{route}?key={}&prettyPrint=false{query}", self.key);
        let mut req = self.agent.post(&url).set("Origin", ORIGIN).set("X-Origin", ORIGIN);
        if let Some(cookie) = &self.cookie {
            let sapisid = cookie_value(cookie, "SAPISID")
                .or_else(|| cookie_value(cookie, "__Secure-3PAPISID"))
                .ok_or_else(|| anyhow!("cookie has no SAPISID"))?;
            let ts = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let hash: String = Sha1::digest(format!("{ts} {sapisid} {ORIGIN}"))
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            req = req
                .set("Cookie", cookie)
                .set("X-Goog-AuthUser", "0")
                .set("Authorization", &format!("SAPISIDHASH {ts}_{hash}"));
        }
        match req.send_json(body) {
            Ok(r) => {
                let text = r.into_string()?;
                crate::stats::downloaded(text.len());
                Ok(serde_json::from_str(&text)?)
            }
            Err(ureq::Error::Status(code, _)) => bail!("YouTube answered HTTP {code}"),
            Err(e) => Err(e.into()),
        }
    }

    pub fn signed_in(&self) -> Result<bool> {
        if self.cookie.is_none() {
            return Ok(false);
        }
        let v = self.post("browse", json!({"browseId": "FEmusic_liked_playlists"}), "")?;
        Ok(find_all(&v, "params")
            .iter()
            .filter_map(|p| p.as_array())
            .flatten()
            .any(|p| p["key"] == "logged_in" && p["value"] == "1"))
    }

    /// Fetch a browse page and all of its continuation pages.
    fn pages(&self, id: &str, scope_keys: &[&str], mut each: impl FnMut(&Value)) -> Result<()> {
        let mut page = self.post("browse", json!({ "browseId": id }), "")?;
        // Mixes go on almost forever: a few pages are plenty.
        let most = if id.starts_with("VLRD") { 3 } else { MAX_PAGES };
        for _ in 0..most {
            // Restrict to the main list so that "suggested songs" are not mixed in.
            let scope = scope_keys
                .iter()
                .find_map(|k| find_all(&page, k).first().copied())
                .unwrap_or(&page);
            each(scope);
            let next = if let Some(c) = find_all(scope, "continuationCommand").first() {
                c["token"].as_str().map(|t| (json!({ "continuation": t }), String::new()))
            } else {
                find_all(scope, "nextContinuationData")
                    .first()
                    .and_then(|c| c["continuation"].as_str())
                    .map(|t| (json!({}), format!("&ctoken={t}&continuation={t}&type=next")))
            };
            let Some((body, query)) = next else { break };
            page = self.post("browse", body, &query)?;
        }
        Ok(())
    }

    pub fn library(&self) -> Result<Vec<Playlist>> {
        let mut out = vec![Playlist {
            id: "VLLM".into(),
            name: "Liked Music".into(),
        }];
        self.pages("FEmusic_liked_playlists", &["gridRenderer", "gridContinuation"], |v| {
            for p in parse_playlists(v) {
                if p.id != "VLSE" && !out.iter().any(|o| o.id == p.id) {
                    out.push(p);
                }
            }
        })?;
        Ok(out)
    }

    /// The YouTube Music home page, section by section.
    pub fn home(&self) -> Result<Vec<Shelf>> {
        let mut page = self.post("browse", json!({"browseId": "FEmusic_home"}), "")?;
        let mut shelves = Vec::new();
        for _ in 0..8 {
            shelves.extend(parse_shelves(&page));
            // The page's own "more sections" token, not one belonging to a row.
            let next = ["sectionListRenderer", "sectionListContinuation"]
                .iter()
                .find_map(|k| find_all(&page, k).first().copied())
                .and_then(|list| list["continuations"][0]["nextContinuationData"]["continuation"].as_str())
                .map(str::to_string);
            let Some(t) = next else { break };
            page = self.post("browse", json!({}), &format!("&ctoken={t}&continuation={t}&type=next"))?;
        }
        Ok(shelves)
    }

    pub fn playlist(&self, id: &str) -> Result<Vec<Track>> {
        if id.starts_with("MPRE") {
            return self.album(id);
        }
        let mut out = Vec::new();
        self.pages(
            id,
            &[
                "musicPlaylistShelfRenderer",
                "musicPlaylistShelfContinuation",
                "appendContinuationItemsAction",
            ],
            |v| out.extend(parse_tracks(v)),
        )?;
        Ok(out)
    }

    fn album(&self, id: &str) -> Result<Vec<Track>> {
        let page = self.post("browse", json!({ "browseId": id }), "")?;
        let artist = find_all(&page, "straplineTextOne").first().map(|a| runs(a)).unwrap_or_default();
        let mut tracks = parse_tracks(&page);
        for t in &mut tracks {
            // Album rows leave the artist out, or show a play count instead.
            if t.artist.is_empty() || t.artist.ends_with(" plays") {
                t.artist.clone_from(&artist);
            }
        }
        Ok(tracks)
    }

    pub fn search(&self, query: &str) -> Result<Vec<Track>> {
        // The parameter restricts results to songs.
        let v = self.post(
            "search",
            json!({"query": query, "params": "EgWKAQIIAWoMEA4QChADEAQQCRAF"}),
            "",
        )?;
        Ok(parse_tracks(&v))
    }

    /// Songs similar to `id`, as YouTube Music's own radio would queue them.
    pub fn radio(&self, id: &str) -> Result<Vec<Track>> {
        let v = self.post(
            "next",
            json!({"videoId": id, "playlistId": format!("RDAMVM{id}"), "isAudioOnly": true}),
            "",
        )?;
        Ok(find_all(&v, "playlistPanelVideoRenderer")
            .iter()
            .filter_map(|r| {
                Some(Track {
                    id: r["videoId"].as_str()?.into(),
                    title: runs(&r["title"]),
                    artist: runs(&r["longBylineText"]).split(" • ").next().unwrap_or("").into(),
                    secs: parse_time(&runs(&r["lengthText"])).unwrap_or(0),
                })
            })
            .collect())
    }

    /// Playlists YouTube Music suggests next to this song (its "Related" tab).
    pub fn related(&self, id: &str) -> Result<Vec<Playlist>> {
        let next = self.post(
            "next",
            json!({"videoId": id, "playlistId": format!("RDAMVM{id}"), "isAudioOnly": true}),
            "",
        )?;
        let tab = find_all(&next, "browseEndpoint")
            .iter()
            .filter_map(|e| e["browseId"].as_str())
            .find(|b| b.starts_with("MPTR"))
            .ok_or_else(|| anyhow!("no suggestions for this song"))?;
        Ok(parse_playlists(&self.post("browse", json!({ "browseId": tab }), "")?))
    }

    pub fn like(&self, id: &str) -> Result<()> {
        self.post("like/like", json!({"target": {"videoId": id}}), "")?;
        Ok(())
    }
}

fn parse_playlists(v: &Value) -> Vec<Playlist> {
    find_all(v, "musicTwoRowItemRenderer")
        .iter()
        .filter_map(|r| {
            let id = r["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str()?;
            id.starts_with("VL").then(|| Playlist {
                id: id.into(),
                name: runs(&r["title"]),
            })
        })
        .collect()
}

fn parse_shelves(page: &Value) -> Vec<Shelf> {
    find_all(page, "musicCarouselShelfRenderer")
        .iter()
        .filter_map(|shelf| {
            let title = runs(&shelf["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"]);
            let contents = &shelf["contents"];
            let (mut lists, mut songs) = (Vec::new(), parse_tracks(contents));
            for tile in find_all(contents, "musicTwoRowItemRenderer") {
                let name = runs(&tile["title"]);
                let link = &tile["navigationEndpoint"];
                if let Some(id) = link["watchEndpoint"]["videoId"].as_str() {
                    let artist = runs(&tile["subtitle"])
                        .split(" • ")
                        .find(|part| *part != "Song" && *part != "Video")
                        .unwrap_or("")
                        .to_string();
                    songs.push(Track { id: id.into(), title: name, artist, secs: 0 });
                } else if let Some(id) = link["browseEndpoint"]["browseId"].as_str() {
                    // Playlists, mixes and albums; podcasts are left out.
                    if id.starts_with("VL") || id.starts_with("MPRE") {
                        lists.push(Playlist { id: id.into(), name });
                    }
                }
            }
            let empty = lists.is_empty() && songs.is_empty();
            (!title.is_empty() && !empty).then_some(Shelf { title, lists, songs })
        })
        .collect()
}

pub fn parse_tracks(v: &Value) -> Vec<Track> {
    find_all(v, "musicResponsiveListItemRenderer")
        .iter()
        .filter_map(|r| {
            let id = r["playlistItemData"]["videoId"].as_str().or_else(|| {
                find_all(&r["overlay"], "watchEndpoint")
                    .first()
                    .and_then(|w| w["videoId"].as_str())
            })?;
            if r["musicItemRendererDisplayPolicy"] == "MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT" {
                return None; // unavailable in this region or removed
            }
            let column = |i: usize| {
                runs(&r["flexColumns"][i]["musicResponsiveListItemFlexColumnRenderer"]["text"])
            };
            let (title, byline) = (column(0), column(1));
            if title.is_empty() {
                return None;
            }
            let mut parts = byline.split(" • ").filter(|p| *p != "Song" && *p != "Video");
            let artist = parts.next().unwrap_or("").to_string();
            let secs = parse_time(&runs(
                &r["fixedColumns"][0]["musicResponsiveListItemFixedColumnRenderer"]["text"],
            ))
            .or_else(|| byline.split(" • ").filter_map(parse_time).last())
            .unwrap_or(0);
            Some(Track { id: id.into(), title, artist, secs })
        })
        .collect()
}

/// Every value stored under `key`, anywhere in the tree, in document order.
pub fn find_all<'a>(v: &'a Value, key: &str) -> Vec<&'a Value> {
    fn walk<'a>(v: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
        match v {
            Value::Object(map) => {
                for (k, child) in map {
                    if k == key {
                        out.push(child);
                    } else {
                        walk(child, key, out);
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|c| walk(c, key, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, key, &mut out);
    out
}

fn runs(text: &Value) -> String {
    match text["runs"].as_array() {
        Some(r) => r.iter().filter_map(|x| x["text"].as_str()).collect(),
        None => text["simpleText"].as_str().unwrap_or("").into(),
    }
}

fn parse_time(s: &str) -> Option<u32> {
    if !s.contains(':') {
        return None;
    }
    s.trim()
        .split(':')
        .try_fold(0u32, |acc, p| Some(acc * 60 + p.parse::<u32>().ok()?))
}

fn between(s: &str, start: &str, end: &str) -> Option<String> {
    let from = s.find(start)? + start.len();
    let len = s[from..].find(end)?;
    Some(s[from..from + len].to_string())
}

fn cookie_value<'a>(cookie: &'a str, name: &str) -> Option<&'a str> {
    cookie
        .split(';')
        .filter_map(|c| c.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_track_row() {
        let v = json!({"x": [{"musicResponsiveListItemRenderer": {
            "playlistItemData": {"videoId": "abc"},
            "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Title"}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                    {"text": "Song"}, {"text": " • "}, {"text": "Artist"}, {"text": " • "}, {"text": "3:05"}]}}}
            ]
        }}]});
        assert_eq!(
            parse_tracks(&v),
            vec![Track { id: "abc".into(), title: "Title".into(), artist: "Artist".into(), secs: 185 }]
        );
    }

    #[test]
    fn parses_a_home_section() {
        let tile = |title: &str, link: Value| {
            json!({"musicTwoRowItemRenderer": {"title": {"runs": [{"text": title}]},
                "subtitle": {"runs": [{"text": "Artist • 3M views"}]}, "navigationEndpoint": link}})
        };
        let page = json!({"musicCarouselShelfRenderer": {
            "header": {"musicCarouselShelfBasicHeaderRenderer": {"title": {"runs": [{"text": "Mixed for you"}]}}},
            "contents": [
                tile("My Mix 1", json!({"browseEndpoint": {"browseId": "VLRD1"}})),
                tile("A show", json!({"browseEndpoint": {"browseId": "MPSP1"}})),
                tile("A clip", json!({"watchEndpoint": {"videoId": "vid"}})),
            ]
        }});
        let shelves = parse_shelves(&page);
        assert_eq!(shelves[0].title, "Mixed for you");
        assert_eq!(shelves[0].lists.len(), 1);
        assert_eq!(shelves[0].songs, vec![Track { id: "vid".into(), title: "A clip".into(), artist: "Artist".into(), secs: 0 }]);
    }

    #[test]
    fn reads_cookie_and_time() {
        assert_eq!(cookie_value("a=1; SAPISID=x/y; b=2", "SAPISID"), Some("x/y"));
        assert_eq!(parse_time("1:02:03"), Some(3723));
        assert_eq!(parse_time("12M views"), None);
    }
}
