use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use futures_util::{Stream, StreamExt, TryStreamExt, stream};
use html5ever::tokenizer::{BufferQueue, Token, TokenSink, TokenSinkResult, Tokenizer};
use serde_json::{Value, json};

use super::{Client, Entry, LIBRARY_PAGE, PAGE, SignedOut, Source, Track, art, artist_names, entity_uri, parse_track, track_data, valid_id};
use crate::backend::Backend;
use crate::locale::{ENGLISH, Locale};
use crate::model::Track as YtTrack;
use crate::transfer::{Transfer, search_song};

#[cfg(test)]
mod tests;

pub const LIKED_URI: &str = "spotify:collection:tracks";
const TTL: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facet {
    /// The value to pass back when fetching this facet; empty means All.
    pub id: String,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Playlist,
    Album,
    Artist,
    Station,
    Show,
    Audiobook,
    Episode,
    Track,
    LikedSongs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub uri: String,
    pub kind: ItemKind,
    pub name: String,
    pub subtitle: Option<String>,
    pub art: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub uri: String,
    pub title: Option<String>,
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeFeed {
    pub facets: Vec<Facet>,
    pub sections: Vec<Section>,
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn label(value: &Value) -> Option<&str> {
    ["transformedLabel", "translatedBaseText", "text"].into_iter().find_map(|field| text(&value[field]))
}

#[derive(Default)]
struct DescriptionText(RefCell<String>);

impl TokenSink for DescriptionText {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        match token {
            Token::CharacterTokens(text) => self.0.borrow_mut().push_str(&text),
            Token::TagToken(tag) if tag.name.as_ref() == "br" => self.0.borrow_mut().push(' '),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn description_text(value: &Value) -> Option<String> {
    let html = text(value)?;
    let input = BufferQueue::default();
    input.push_back(html.into());
    let tokenizer = Tokenizer::new(DescriptionText::default(), Default::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let text = tokenizer.sink.0.into_inner();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn parse_home(body: &Value) -> Result<HomeFeed> {
    let home = &body["data"]["home"];
    let raw_chips = home["homeChips"].as_array().with_context(|| {
        format!("Spotify's home response is missing homeChips (home type: {})", home["__typename"].as_str().unwrap_or("missing"))
    })?;
    let mut facets = vec![Facet { id: String::new(), label: crate::tr!("dashboard-all").to_owned() }];
    for chip in raw_chips {
        let id = text(&chip["id"]).context("Spotify's home chip is missing its id")?;
        let label = label(&chip["label"]).context("Spotify's home chip is missing its label")?;
        facets.push(Facet { id: id.to_owned(), label: label.to_owned() });
    }
    let raw_sections = home["sectionContainer"]["sections"]["items"].as_array().context("Spotify's home response is missing sectionContainer.sections.items")?;
    let mut sections = Vec::new();
    let mut dropped = 0;
    for section in raw_sections {
        let uri = text(&section["uri"]).context("Spotify's home section is missing its URI")?;
        let items = section["sectionItems"]["items"].as_array().context("Spotify's home section is missing sectionItems.items")?;
        let Some(title) = label(&section["data"]["title"]) else { continue };
        let cards: Vec<_> = items.iter().filter_map(|item| parse_item(&item["content"], &item["uri"])).collect();
        dropped += items.len() - cards.len();
        if !cards.is_empty() {
            sections.push(Section { uri: uri.to_owned(), title: Some(title.to_owned()), items: cards });
        }
    }
    log_dropped("home", dropped);
    Ok(HomeFeed { facets, sections })
}

pub(super) fn log_dropped(section: &str, count: usize) {
    if count != 0 {
        log::debug!("Spotify {section}: dropped {count} unsupported items");
    }
}

fn parse_item(wrapper: &Value, outer_uri: &Value) -> Option<Item> {
    let data = &wrapper["data"];
    wrapper["__typename"].as_str()?;
    if !data.is_object() || matches!(data["__typename"].as_str(), Some("NotFound" | "RestrictedContent")) {
        return None;
    }
    let uri = entity_uri(wrapper, data).or_else(|| text(outer_uri))?;
    let (kind, id) = uri.strip_prefix("spotify:")?.split_once(':')?;
    let kind = match kind {
        "playlist" if data["format"] == "inspiredby-mix" => ItemKind::Station,
        "playlist" => ItemKind::Playlist,
        "album" => ItemKind::Album,
        "artist" => ItemKind::Artist,
        "station" => ItemKind::Station,
        "show" => ItemKind::Show,
        "audiobook" => ItemKind::Audiobook,
        "episode" => ItemKind::Episode,
        "track" => ItemKind::Track,
        _ => return None,
    };
    if id.is_empty() {
        return None;
    }
    let name = text(&data["name"]).or_else(|| text(&data["profile"]["name"]))?.to_owned();
    let description = || description_text(&data["description"]);
    let artists = || {
        let names = artist_names(data["artists"]["items"].as_array()?);
        (!names.is_empty()).then(|| names.join(", "))
    };
    let (subtitle, art) = match kind {
        ItemKind::Playlist | ItemKind::Station => {
            let subtitle = description().or_else(|| text(&data["ownerV2"]["data"]["name"]).map(str::to_owned));
            let image = data["images"]["items"].as_array().and_then(|items| items.first());
            (subtitle, image.and_then(|i| art(&i["sources"])).or_else(|| art(&data["coverArt"]["sources"])))
        }
        ItemKind::Album => (artists(), art(&data["coverArt"]["sources"])),
        ItemKind::Artist => (None, art(&data["visuals"]["avatarImage"]["sources"])),
        ItemKind::Track => (artists(), art(&data["albumOfTrack"]["coverArt"]["sources"])),
        _ => (text(&data["publisher"]["name"]).map(str::to_owned).or_else(description), art(&data["coverArt"]["sources"])),
    };
    Some(Item { uri: uri.to_owned(), kind, name, subtitle, art })
}

fn playlist_tile(entry: Entry) -> Item {
    let (uri, kind) = match entry.source {
        Source::Playlist(id) => (format!("spotify:playlist:{id}"), ItemKind::Playlist),
        Source::Liked => (LIKED_URI.to_owned(), ItemKind::LikedSongs),
    };
    Item { uri, kind, name: entry.name, subtitle: (!entry.owner.is_empty()).then_some(entry.owner), art: entry.art }
}

impl Client {
    pub async fn home(&self, facet: &str) -> Result<HomeFeed> {
        let time_zone = localzone::get_local_zone().unwrap_or_else(|| "UTC".into());
        let body = self.query("home", json!({
            "homeEndUserIntegration": "INTEGRATION_WEB_PLAYER", "timeZone": time_zone, "sp_t": "", "facet": facet,
            "sectionItemsLimit": 10, "includeEpisodeContentRatingsV2": false,
        })).await?;
        if let Some(err) = body["errors"].as_array().and_then(|errors| errors.first()) {
            if err["message"] == "PersistedQueryNotFound" {
                bail!("Spotify rejected the persisted home query hash");
            }
            if body["data"]["home"].is_null() {
                bail!("Spotify returned a GraphQL error for the home query");
            }
        }
        parse_home(&body)
    }

    pub async fn library_tiles(&self) -> Result<Vec<Item>> {
        ensure!(self.signed_in, crate::tr!("transfer-error-library-sign-in"));
        let (playlists, albums, artists) = tokio::try_join!(self.playlist_library(), self.library_items("Albums"), self.library_items("Artists"))?;
        let mut tiles: Vec<_> = playlists.into_iter().map(playlist_tile).collect();
        let playlist_count = tiles.len();
        tiles.extend(albums.iter().chain(&artists).filter_map(|wrapper| parse_item(wrapper, &Value::Null)));
        log_dropped("library", albums.len() + artists.len() - (tiles.len() - playlist_count));
        Ok(tiles)
    }

    async fn station_playlist_id(&self, seed: &str) -> Result<String> {
        let response: Value = self.http.get(format!("https://spclient.wg.spotify.com/inspiredby-mix/v2/seed_to_playlist/spotify:{seed}"))
            .query(&[("response-format", "json")])
            .bearer_auth(&self.access_token)
            .header("Client-Token", &self.client_token)
            .header("Accept", "application/json")
            .send().await?.error_for_status().context("Spotify could not resolve the radio station")?.json().await?;
        Ok(station_playlist(&response)?.to_owned())
    }
}

/// The songs of `uri` from the one at `from` (as Spotify counts them, unreadable ones too) on.
fn item_tracks<'a, F>(uri: &'a str, pick: Option<&'a Pick>, client: impl Fn() -> F + Copy + 'a) -> impl Stream<Item = Result<Track>> + 'a
where
    F: Future<Output = Result<Arc<Client>>>,
{
    stream::once(async move {
        let source = Arc::new(TrackSource::of(uri, client).await?);
        let limit = source.page_size();
        let from = pick.map_or(0, |p| p.offset);
        Ok::<_, anyhow::Error>(paged(from, move |offset| {
            let source = source.clone();
            async move {
                let body = source.fetch(&*client().await?, offset, limit).await?;
                let (total, items) = source.items(&body)?;
                let mut tracks = items.iter().map(parse_track);
                let first = if pick.is_some() && offset == from {
                    Some(tracks.next().flatten().ok_or(Refused::Moved)?)
                } else {
                    None
                };
                Ok((total, items.len(), first.into_iter().chain(tracks.flatten()).collect()))
            }
        }))
    }).try_flatten()
}

/// The songs from `from` on, a page at a time: `page` fetches the one at an offset, and says
/// how many songs there are in all, how many it had, and the ones of those that can be read.
fn paged<F, P>(from: usize, mut page: F) -> impl Stream<Item = Result<Track>>
where
    F: FnMut(usize) -> P,
    P: Future<Output = Result<(usize, usize, Vec<Track>)>>,
{
    stream::try_unfold(Some(from), move |offset| {
        let fetched = offset.map(|at| (at, page(at)));
        async move {
            let Some((at, fetched)) = fetched else { return Ok::<_, anyhow::Error>(None) };
            let (total, len, tracks) = fetched.await?;
            Ok(Some((stream::iter(tracks.into_iter().map(Ok)), next_offset(at, total, len)?)))
        }
    }).try_flatten()
}

enum TrackSource {
    Liked,
    Playlist(String),
    /// By its URI.
    Album(String),
    Single(String),
}

impl TrackSource {
    /// `client` is only asked for to find a station's playlist.
    async fn of<F>(uri: &str, client: impl Fn() -> F) -> Result<Self>
    where
        F: Future<Output = Result<Arc<Client>>>,
    {
        Ok(match uri.strip_prefix("spotify:").and_then(|uri| uri.split_once(':')) {
            Some(("collection", "tracks")) => Self::Liked,
            Some(("playlist", id)) if valid_id(id) => Self::Playlist(id.to_owned()),
            Some(("album", id)) if valid_id(id) => Self::Album(uri.to_owned()),
            Some(("station", seed)) if seed.split_once(':').is_some_and(|(kind, id)| matches!(kind, "album" | "artist" | "playlist" | "track") && valid_id(id)) => {
                Self::Playlist(client().await?.station_playlist_id(seed).await?)
            }
            Some(("track", id)) if valid_id(id) => Self::Single(uri.to_owned()),
            _ => bail!(crate::tr!("transfer-error-unsupported-spotify-playback")),
        })
    }

    /// The most songs one request brings.
    fn page_size(&self) -> usize {
        if matches!(self, Self::Playlist(_)) { PAGE } else { LIBRARY_PAGE }
    }

    async fn fetch(&self, client: &Client, offset: usize, limit: usize) -> Result<Value> {
        match self {
            Self::Liked => client.liked_page(offset, limit).await,
            Self::Playlist(id) => client.page(id, offset, limit).await,
            Self::Album(uri) => client.query("getAlbum", json!({"uri": uri, "locale": "", "offset": offset, "limit": limit})).await,
            Self::Single(uri) => client.query("decorateContextTracks", json!({"uris": [uri]})).await,
        }
    }

    /// How many songs it has in all, and the ones in `body`.
    fn items<'a>(&self, body: &'a Value) -> Result<(usize, &'a [Value])> {
        match self {
            Self::Liked => track_page(body),
            Self::Playlist(_) => track_page(&body["content"]),
            Self::Album(_) => album_page(body),
            Self::Single(_) => {
                let items = body["data"]["tracks"].as_array().context("Spotify's track metadata is missing data.tracks")?;
                Ok((items.len(), items.as_slice()))
            }
        }
    }

    /// What a list's page says of it, from its first page.
    fn info(&self, body: &Value) -> ListInfo {
        match self {
            Self::Playlist(_) => ListInfo {
                name: text(&body["name"]).map(str::to_owned),
                byline: text(&body["ownerV2"]["data"]["name"]).map(str::to_owned),
                description: description_text(&body["description"]),
                art: cover(&body["images"]["items"][0]["sources"]),
            },
            Self::Album(_) => {
                let album = &body["data"]["albumUnion"];
                let artists = album["artists"]["items"].as_array().map(|a| artist_names(a).join(", ")).filter(|a| !a.is_empty());
                ListInfo { name: text(&album["name"]).map(str::to_owned), byline: artists, description: None, art: cover(&album["coverArt"]["sources"]) }
            }
            Self::Liked | Self::Single(_) => ListInfo::default(),
        }
    }
}

/// Where the page after one of `len` songs at `offset` starts, of `total`: `None` at the end.
fn next_offset(offset: usize, total: usize, len: usize) -> Result<Option<usize>> {
    let next = offset + len;
    ensure!(next >= total || len != 0, "Spotify's track list ended before its reported track count");
    Ok((next < total).then_some(next))
}

/// The biggest picture.
fn cover(sources: &Value) -> Option<String> {
    let biggest = sources.as_array()?.iter().max_by_key(|s| s["width"].as_u64().unwrap_or(0))?;
    text(&biggest["url"]).map(str::to_owned)
}

/// A playlist's, an album's or Liked Songs' own page: what it is, and its songs as far as
/// they've been fetched.
#[derive(Clone)]
pub struct Listing {
    pub info: ListInfo,
    /// How many songs Spotify says it has, unreadable ones too.
    pub total: usize,
    pub tracks: Vec<ListedTrack>,
    /// Where the next page starts; `None`: they're all here.
    pub next: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListInfo {
    pub name: Option<String>,
    /// A playlist's owner, an album's artists.
    pub byline: Option<String>,
    pub description: Option<String>,
    pub art: Option<String>,
}

#[derive(Clone)]
pub struct ListedTrack {
    pub track: Track,
    pub album: Option<String>,
    /// Where it is in the list as Spotify counts it: where playing from it starts.
    pub offset: usize,
}

/// The songs on `body`, a page of `source` from `offset`, and where the next page starts.
fn listed(source: &TrackSource, body: &Value, offset: usize) -> Result<(Vec<ListedTrack>, Option<usize>)> {
    let (total, items) = source.items(body)?;
    let next = next_offset(offset, total, items.len())?;
    let tracks = items.iter().enumerate().filter_map(|(i, item)| {
        let album = text(&track_data(item).1["albumOfTrack"]["name"]).map(str::to_owned);
        Some(ListedTrack { track: parse_track(item)?, album, offset: offset + i })
    });
    Ok((tracks.collect(), next))
}

fn listing(source: &TrackSource, body: &Value) -> Result<Listing> {
    let (total, _) = source.items(body)?;
    let (tracks, next) = listed(source, body, 0)?;
    Ok(Listing { info: source.info(body), total, tracks, next })
}

impl Listing {
    /// Its songs fetched again, `fresh`, start the same as the ones here: these stay, with the
    /// pages after the first that have been fetched since.
    fn still(&self, fresh: &Self) -> bool {
        fn key(t: &ListedTrack) -> (usize, Option<&str>, &str) {
            (t.offset, t.track.uri.as_deref(), t.track.name.as_str())
        }
        self.info == fresh.info
            && self.total == fresh.total
            && self.tracks.iter()
                .take_while(|t| t.offset < fresh.next.unwrap_or(fresh.total))
                .map(key)
                .eq(fresh.tracks.iter().map(key))
    }
}

fn track_page(page: &Value) -> Result<(usize, &[Value])> {
    let total = page["totalCount"].as_u64().context("Spotify's track page is missing totalCount")? as usize;
    let items = page["items"].as_array().context("Spotify's track page is missing items")?;
    Ok((total, items))
}

fn album_page(body: &Value) -> Result<(usize, &[Value])> {
    track_page(&body["data"]["albumUnion"]["tracksV2"]).context("Spotify's album response has invalid tracksV2")
}

fn station_playlist(body: &Value) -> Result<&str> {
    let items = body["mediaItems"].as_array().context("Spotify's radio response is missing mediaItems")?;
    items.iter().filter_map(|item| item["uri"].as_str()?.strip_prefix("spotify:playlist:")).find(|id| valid_id(id))
        .context("Spotify did not return a playlist for this radio station")
}

/// `None` means no result has arrived for this key.
pub type DashboardResult<T> = Option<Result<Arc<T>, String>>;

struct Cached<T> {
    result: DashboardResult<T>,
    fetched: Option<Instant>,
    loading: bool,
}

impl<T> Default for Cached<T> {
    fn default() -> Self {
        Self { result: None, fetched: None, loading: false }
    }
}

/// When a kept result is fetched again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fetch {
    /// Only if nothing has been asked for yet.
    IfMissing,
    /// Also once the cache window has passed.
    IfStale,
    Now,
}

impl<T> Cached<T> {
    fn request(&mut self, now: Instant, refresh: bool) -> (DashboardResult<T>, bool) {
        self.ask(now, if refresh { Fetch::Now } else { Fetch::IfStale })
    }

    fn ask(&mut self, now: Instant, when: Fetch) -> (DashboardResult<T>, bool) {
        let due = match when {
            Fetch::IfMissing => self.fetched.is_none(),
            Fetch::IfStale => self.fetched.is_none_or(|at| now.duration_since(at) >= TTL),
            Fetch::Now => true,
        };
        let fetch = !self.loading && due;
        self.loading |= fetch;
        (self.result.clone(), fetch)
    }

    fn finish(&mut self, now: Instant, outcome: Result<T>) {
        self.loading = false;
        self.fetched = Some(now);
        match outcome {
            Ok(value) => self.result = Some(Ok(Arc::new(value))),
            Err(e) if matches!(self.result, Some(Ok(_))) => log::warn!("Spotify dashboard refresh: {e:#}"),
            Err(e) => self.result = Some(Err(format!("{e:#}"))),
        }
    }
}

#[derive(Default)]
struct Clients(tokio::sync::Mutex<Option<Arc<Client>>>);

impl Clients {
    async fn get(&self, connect: impl Future<Output = Result<Client>>) -> Result<Arc<Client>> {
        let mut slot = self.0.lock().await;
        if let Some(client) = slot.as_ref().filter(|c| c.tokens_valid()) {
            return Ok(client.clone());
        }
        let client = Arc::new(connect.await?);
        *slot = Some(client.clone());
        Ok(client)
    }
}

#[derive(Default)]
pub(in crate::transfer) struct Cache {
    generation: u64,
    language: String,
    locale_generation: u64,
    feeds: HashMap<String, Cached<HomeFeed>>,
    library: Cached<Vec<Item>>,
    /// Lists' own pages, by URI.
    lists: HashMap<String, ListSlot>,
    clients: Arc<Clients>,
}

/// A list's first page, and the later ones being fetched.
#[derive(Default)]
struct ListSlot {
    list: Cached<Listing>,
    reload: bool,
    /// Counts the lists it has shown: a later page goes only onto the one it was asked for.
    generation: u64,
    /// The later page on its way: for which list, and from where.
    more: Option<MorePage>,
    /// Why the last later page couldn't be had.
    more_failed: Option<String>,
}

/// A later page asked for: the list's generation, and its offset.
type MorePage = (u64, usize);

impl ListSlot {
    fn ask(&mut self, now: Instant, when: Fetch) -> bool {
        self.reload |= when == Fetch::Now;
        self.list.ask(now, when).1
    }

    fn state(&self) -> ListState {
        ListState { list: self.list.result.clone(), loading: self.list.loading, more: self.more.is_some(), more_failed: self.more_failed.clone() }
    }

    /// Its first page came again. On a visit (`keep_later`), the pages after it stay if it
    /// starts the same; otherwise the list is only what came now, and a later page asked for
    /// before is for a list no longer shown.
    fn finish(&mut self, now: Instant, outcome: Result<Listing>, keep_later: bool) {
        let keep_later = !std::mem::take(&mut self.reload) && keep_later;
        let outcome = outcome.map(|fresh| match &self.list.result {
            Some(Ok(kept)) if keep_later && kept.still(&fresh) => (**kept).clone(),
            _ => {
                self.generation = self.generation.wrapping_add(1);
                self.more = None;
                self.more_failed = None;
                fresh
            }
        });
        self.list.finish(now, outcome);
    }

    /// The next page to fetch, if it's not all here and none is on its way. One that failed
    /// is asked for again only on `retry`.
    fn ask_more(&mut self, retry: bool) -> Option<MorePage> {
        let Some(Ok(list)) = &self.list.result else { return None };
        if self.list.loading || self.more.is_some() || (self.more_failed.is_some() && !retry) {
            return None;
        }
        self.more = list.next.map(|offset| (self.generation, offset));
        self.more_failed = None;
        self.more
    }

    /// The later page `page` came: after the songs before it, if it's for the list shown.
    fn finish_more(&mut self, page: MorePage, outcome: Result<(Vec<ListedTrack>, Option<usize>)>) {
        if self.more != Some(page) {
            return;
        }
        self.more = None;
        match outcome {
            Ok((tracks, next)) => {
                if let Some(Ok(list)) = &mut self.list.result
                    && list.next == Some(page.1)
                {
                    let list = Arc::make_mut(list);
                    list.tracks.extend(tracks);
                    list.next = next;
                }
            }
            Err(e) => self.more_failed = Some(format!("{e:#}")),
        }
    }
}

/// A list as its page shows it.
pub struct ListState {
    pub list: DashboardResult<Listing>,
    /// Its first page is being fetched (again).
    pub loading: bool,
    /// A later page is on its way.
    pub more: bool,
    pub more_failed: Option<String>,
}

impl Cache {
    pub(in crate::transfer) fn invalidate(&mut self) {
        *self = Self { generation: self.generation.wrapping_add(1), ..Self::default() };
    }

    fn use_language(&mut self, language: &str) -> (u64, u64) {
        if self.language != language {
            self.language = language.to_owned();
            self.locale_generation = self.locale_generation.wrapping_add(1);
            self.feeds.clear();
            self.library = Cached::default();
            self.lists.clear();
            self.clients = Arc::default();
        }
        self.scope()
    }

    fn scope(&self) -> (u64, u64) {
        (self.generation, self.locale_generation)
    }
}

fn dashboard_language(ui: String, content: Locale) -> String {
    if content == ENGLISH {
        return ui;
    }
    if content.hl.split('-').skip(1).any(|s| s.len() == 2 || s.bytes().all(|b| b.is_ascii_digit())) {
        return content.hl.to_owned();
    }
    format!("{}-{}", content.hl, content.gl)
}

impl Transfer {
    async fn dashboard_client(&self, clients: &Clients, allow_anonymous: bool, language: &str) -> Result<Arc<Client>> {
        let client = clients.get(async {
            let cookie = self.cookie();
            if !allow_anonymous && cookie.is_none() {
                bail!(crate::tr!("transfer-error-library-sign-in"));
            }
            match Client::connect_with_language(cookie.as_deref(), &self.data_dir, language.to_owned()).await {
                Err(e) if e.is::<SignedOut>() => Client::connect_with_language(None, &self.data_dir, language.to_owned()).await,
                other => other,
            }
        }).await?;
        if !allow_anonymous && !client.signed_in {
            bail!(SignedOut);
        }
        Ok(client)
    }

    /// Fetches at most once per facet during the cache window. Pass `refresh` once for an explicit reload.
    pub fn dashboard_home(self: &Arc<Self>, rt: &Backend, facet: &str, refresh: bool) -> DashboardResult<HomeFeed> {
        let language = dashboard_language(crate::i18n::current(), rt.api().locale());
        let mut cache = self.dashboard.lock().unwrap();
        let scope = cache.use_language(&language);
        let (result, fetch) = cache.feeds.entry(facet.to_owned()).or_default().request(Instant::now(), refresh);
        if fetch {
            let clients = cache.clients.clone();
            let this = self.clone();
            let facet = facet.to_owned();
            rt.spawn(async move {
                let outcome = async { this.dashboard_client(&clients, true, &language).await?.home(&facet).await }.await;
                {
                    let mut cache = this.dashboard.lock().unwrap();
                    if cache.scope() != scope {
                        return;
                    }
                    cache.feeds.get_mut(&facet).unwrap().finish(Instant::now(), outcome);
                }
                this.wake();
            });
        }
        result
    }

    /// Fetches quick-access tiles independently of Home so either can load if the other fails.
    pub fn dashboard_library(self: &Arc<Self>, rt: &Backend, refresh: bool) -> DashboardResult<Vec<Item>> {
        let language = dashboard_language(crate::i18n::current(), rt.api().locale());
        let mut cache = self.dashboard.lock().unwrap();
        let scope = cache.use_language(&language);
        let (result, fetch) = cache.library.request(Instant::now(), refresh);
        if fetch {
            let clients = cache.clients.clone();
            let this = self.clone();
            rt.spawn(async move {
                let outcome = async { this.dashboard_client(&clients, false, &language).await?.library_tiles().await }.await;
                {
                    let mut cache = this.dashboard.lock().unwrap();
                    if cache.scope() != scope {
                        return;
                    }
                    cache.library.finish(Instant::now(), outcome);
                }
                this.wake();
            });
        }
        result
    }

    /// A playlist's, an album's or Liked Songs' own page by its URI: its first page fetched
    /// `when`, and the next one too on `more` (a failed one again on `retry`).
    pub fn dashboard_list(self: &Arc<Self>, rt: &Backend, uri: &str, when: Fetch, more: bool, retry: bool) -> ListState {
        let language = dashboard_language(crate::i18n::current(), rt.api().locale());
        let mut cache = self.dashboard.lock().unwrap();
        let scope = cache.use_language(&language);
        let clients = cache.clients.clone();
        let slot = cache.lists.entry(uri.to_owned()).or_default();
        let fetch = slot.ask(Instant::now(), when);
        let more = if more && !fetch { slot.ask_more(retry) } else { None };
        let state = slot.state();
        drop(cache);
        let spawn = |page: Option<MorePage>| {
            let (this, clients, language, uri) = (self.clone(), clients.clone(), language.clone(), uri.to_owned());
            rt.spawn(async move {
                let fetched = async {
                    let client = this.dashboard_client(&clients, uri != LIKED_URI, &language).await?;
                    let source = TrackSource::of(&uri, || std::future::ready(Ok(client.clone()))).await?;
                    let body = source.fetch(&client, page.map_or(0, |(_, offset)| offset), LIBRARY_PAGE).await?;
                    Ok::<_, anyhow::Error>((source, body))
                }.await;
                {
                    let mut cache = this.dashboard.lock().unwrap();
                    if cache.scope() != scope {
                        return;
                    }
                    let Some(slot) = cache.lists.get_mut(&uri) else { return };
                    match page {
                        None => slot.finish(Instant::now(), fetched.and_then(|(source, body)| listing(&source, &body)), when == Fetch::IfStale),
                        Some(page) => slot.finish_more(page, fetched.and_then(|(source, body)| listed(&source, &body, page.1))),
                    }
                }
                this.wake();
            });
        };
        if fetch {
            spawn(None);
        }
        if more.is_some() {
            spawn(more);
        }
        state
    }

    /// Which account and language the dashboard's data is for: it changes with them, as its
    /// kept data is dropped.
    pub fn dashboard_scope(&self, rt: &Backend) -> (u64, u64) {
        let language = dashboard_language(crate::i18n::current(), rt.api().locale());
        self.dashboard.lock().unwrap().use_language(&language)
    }

    /// Plays `uri` from its start, or from the song `pick`ed in it on.
    pub fn resolve_spotify_queue(self: &Arc<Self>, rt: &Backend, uri: String, pick: Option<Pick>) -> tokio::sync::mpsc::Receiver<QueueUpdate> {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let this = self.clone();
        let api = rt.api();
        let epoch = api.epoch();
        let language = dashboard_language(crate::i18n::current(), api.locale());
        let (scope, clients) = {
            let mut cache = this.dashboard.lock().unwrap();
            (cache.use_language(&language), cache.clients.clone())
        };
        rt.spawn(async move {
            until_closed(&tx, async {
                let _resolve = this.dashboard_resolve.lock().await;
                let current = || {
                    ensure!(api.epoch() == epoch && this.dashboard.lock().unwrap().scope() == scope, crate::tr!("transfer-error-spotify-playback-account-changed"));
                    Ok(())
                };
                let tracks = item_tracks(&uri, pick.as_ref(), || async {
                    current()?;
                    this.dashboard_client(&clients, uri != LIKED_URI, &language).await
                });
                let api_ref = api.as_ref();
                let (tx_ref, transfer) = (&tx, &this);
                let result = resolve_batches(tracks, pick.as_ref(), |track| async move {
                    current()?;
                    Ok(match search_song(api_ref, &track).await {
                        Ok(Some((song, true))) => Some(song),
                        Ok(_) => None,
                        Err(e) => {
                            log::debug!("Spotify playback search: {e:#}");
                            None
                        }
                    })
                }, |tracks| async move {
                    current()?;
                    tx_ref.send(QueueUpdate::Tracks(tracks)).await?;
                    transfer.wake();
                    Ok(())
                }).await.and_then(|()| current());
                let update = match result {
                    Err(e) => match e.downcast_ref::<Refused>() {
                        Some(why) => QueueUpdate::Refused(*why),
                        None => QueueUpdate::Finished(Err(format!("{e:#}"))),
                    },
                    Ok(()) => QueueUpdate::Finished(Ok(())),
                };
                let _ = tx.send(update).await;
            }).await;
            drop(tx);
            this.wake();
        });
        rx
    }
}

pub enum QueueUpdate {
    Tracks(Vec<YtTrack>),
    /// Nothing plays from the song picked.
    Refused(Refused),
    Finished(Result<(), String>),
}

/// A song of a list picked to play the list from: where it was, and which song it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub offset: usize,
    pub uri: Option<String>,
}

impl Pick {
    pub fn of(t: &ListedTrack) -> Self {
        Self { offset: t.offset, uri: t.track.uri.clone() }
    }

    fn is(&self, t: &Track) -> bool {
        self.uri.is_some() && self.uri == t.uri
    }
}

/// Why a list doesn't play from the song picked in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// It isn't where it was in the list any more.
    Moved,
    /// YouTube Music has no song sure to be it.
    NotFound,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Moved => crate::tr!("dashboard-track-moved"),
            Self::NotFound => crate::tr!("dashboard-track-not-found"),
        })
    }
}

impl std::error::Error for Refused {}

async fn until_closed<T>(tx: &tokio::sync::mpsc::Sender<T>, work: impl Future<Output = ()>) {
    tokio::select! {
        biased;
        () = tx.closed() => {}
        () = work => {}
    }
}

/// `tracks` found on YouTube Music and published in batches, the first one small. From a
/// `pick`, the first of `tracks` has to be that song and be found; the others not found are
/// left out.
async fn resolve_batches<S, P>(
    tracks: impl Stream<Item = Result<Track>>,
    pick: Option<&Pick>,
    search: impl Fn(Track) -> S,
    publish: impl Fn(Vec<YtTrack>) -> P,
) -> Result<()>
where
    S: Future<Output = Result<Option<YtTrack>>>,
    P: Future<Output = Result<()>>,
{
    let search = &search;
    let songs = tracks.enumerate().map(|(i, track)| async move {
        let track = track?;
        match pick.filter(|_| i == 0) {
            Some(pick) if !pick.is(&track) => Err(Refused::Moved.into()),
            Some(_) => Ok(Some(search(track).await?.ok_or(Refused::NotFound)?)),
            None => search(track).await,
        }
    }).buffered(2);
    futures_util::pin_mut!(songs);
    let mut batch = Vec::new();
    let (mut checked, mut size) = (0, 4);
    let mut found_pick = pick.is_none();
    while let Some(song) = songs.next().await {
        match song {
            Ok(song) => {
                found_pick = true;
                batch.extend(song);
            }
            Err(e) => {
                if !batch.is_empty() {
                    publish(batch).await?;
                }
                return Err(e);
            }
        }
        checked += 1;
        if checked == size {
            if !batch.is_empty() {
                publish(std::mem::take(&mut batch)).await?;
                size = 16;
            }
            checked = 0;
        }
    }
    if !batch.is_empty() {
        publish(batch).await?;
    }
    ensure!(found_pick, Refused::Moved);
    Ok(())
}
