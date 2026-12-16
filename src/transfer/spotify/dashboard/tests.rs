use super::*;

fn poll<F: Future>(future: std::pin::Pin<&mut F>) -> std::task::Poll<F::Output> {
    future.poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
}

fn home_fixture() -> Value {
    serde_json::from_str(include_str!("home.json")).unwrap()
}

#[test]
fn home_preserves_section_titles_and_radio_and_album_cards() {
    let feed = parse_home(&home_fixture()).unwrap();
    assert_eq!(feed.facets.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), [""]);
    assert_eq!(feed.sections[0].title.as_deref(), Some("Popular radio"));
    let radio = &feed.sections[0].items[0];
    assert_eq!(radio.name, "Example Radio");
    assert_eq!(radio.kind, ItemKind::Station);
    assert_eq!(radio.uri, "spotify:playlist:0000000000000000000001");
    assert_eq!(radio.art.as_deref(), Some("https://example.invalid/radio"));
    let album = &feed.sections[1].items[0];
    assert_eq!(album.kind, ItemKind::Album);
    assert_eq!(album.subtitle.as_deref(), Some("First Artist, Second Artist"));
}

#[test]
fn home_uses_plain_subtitles_without_losing_link_text() {
    let feed = parse_home(&home_fixture()).unwrap();
    assert_eq!(feed.sections[0].items[0].subtitle.as_deref(), Some("With First Artist / Second Artist & more"));
}

#[test]
fn home_keeps_only_sections_with_headings() {
    let feed = parse_home(&home_fixture()).unwrap();
    let headings: Vec<_> = feed.sections.iter().map(|s| s.title.as_deref()).collect();
    assert_eq!(headings, [Some("Popular radio"), Some("Popular albums and singles")]);
}

#[test]
fn dashboard_language_uses_the_app_locale_with_the_ui_as_its_default() {
    assert_eq!(dashboard_language("en-US".into(), Locale { hl: "ko", gl: "KR" }), "ko-KR");
    assert_eq!(dashboard_language("ko-KR".into(), ENGLISH), "ko-KR");
    assert_eq!(dashboard_language("en-US".into(), Locale { hl: "es-419", gl: "MX" }), "es-419");
}

#[test]
fn changing_dashboard_language_does_not_reuse_the_previous_home_or_library() {
    let mut cache = Cache::default();
    let english = cache.use_language("en-US");
    let now = Instant::now();
    cache.feeds.entry(String::new()).or_default().finish(now, parse_home(&home_fixture()));
    cache.library.finish(now, Ok(Vec::new()));
    let korean = cache.use_language("ko-KR");
    assert_ne!(korean, english);
    assert!(!cache.feeds.contains_key(""));
    assert!(cache.library.request(now, false).0.is_none());
}

#[test]
fn expired_dashboard_results_remain_visible_until_a_refresh_succeeds() {
    fn check<T: Clone + PartialEq + std::fmt::Debug>(slot: &mut Cached<T>, initial: T, replacement: T) {
        let now = Instant::now();
        assert!(matches!(slot.request(now, false), (None, true)));
        slot.finish(now, Ok(initial));
        let shown = slot.request(now, false).0.unwrap().unwrap();
        let later = now + TTL;
        assert_eq!(slot.request(later, false), (Some(Ok(shown.clone())), true));
        assert_eq!(slot.request(later, true), (Some(Ok(shown.clone())), false));
        slot.finish(later, Err(anyhow::anyhow!("offline")));
        assert_eq!(slot.request(later, true), (Some(Ok(shown)), true));
        slot.finish(later, Ok(replacement.clone()));
        assert_eq!(slot.request(later, false), (Some(Ok(Arc::new(replacement))), false));
    }
    let mut cache = Cache::default();
    let initial = parse_home(&home_fixture()).unwrap();
    let replacement = HomeFeed { sections: Vec::new(), facets: initial.facets.clone() };
    check(cache.feeds.entry("music".to_owned()).or_default(), initial.clone(), replacement);
    check(&mut cache.library, Vec::new(), initial.sections[0].items.clone());
}

fn fake_client(language: &str, signed_in: bool) -> Client {
    Client {
        http: reqwest::Client::new(), access_token: String::new(), client_token: String::new(),
        client_version: String::new(), hashes: Default::default(), language: language.to_owned(), signed_in,
        access_expires: std::time::SystemTime::now() + Duration::from_secs(60),
        client_expires: tokio::time::Instant::now() + Duration::from_secs(10),
    }
}

#[tokio::test(start_paused = true)]
async fn dashboard_connections_share_one_login_until_expiry_or_scope_change() {
    let mut cache = Cache::default();
    cache.use_language("en-US");
    let clients = cache.clients.clone();
    let (release, wait) = tokio::sync::oneshot::channel();
    let home = clients.get(async {
        wait.await.unwrap();
        Ok(fake_client("en-US", true))
    });
    let library = clients.get(async { panic!("the library started a second login") });
    futures_util::pin_mut!(home, library);
    assert!(poll(home.as_mut()).is_pending());
    assert!(poll(library.as_mut()).is_pending());
    release.send(()).unwrap();
    let first = home.await.unwrap();
    assert!(Arc::ptr_eq(&first, &library.await.unwrap()));

    tokio::time::advance(Duration::from_secs(10)).await;
    let renewed = clients.get(async { Ok(fake_client("en-US", true)) }).await.unwrap();
    assert!(!Arc::ptr_eq(&renewed, &first));
    cache.use_language("ko-KR");
    let localized = cache.clients.get(async { Ok(fake_client("ko-KR", true)) }).await.unwrap();
    assert_eq!(localized.language, "ko-KR");
    cache.invalidate();
    cache.use_language("ko-KR");
    let signed_out = cache.clients.get(async { Ok(fake_client("ko-KR", false)) }).await.unwrap();
    assert!(!signed_out.signed_in);
}

#[test]
fn home_exposes_server_chip_ids_for_filtering() {
    let mut body = home_fixture();
    body["data"]["home"]["homeChips"] = json!([
        {"id": "music-chip", "label": {"transformedLabel": "Music"}},
        {"id": "podcasts-chip", "label": {"transformedLabel": "Podcasts"}},
        {"id": "audiobooks-chip", "label": {"transformedLabel": "Audiobooks"}}
    ]);
    let feed = parse_home(&body).unwrap();
    assert_eq!((feed.facets[1].id.as_str(), feed.facets[1].label.as_str()), ("music-chip", "Music"));
    assert_eq!((feed.facets[2].id.as_str(), feed.facets[2].label.as_str()), ("podcasts-chip", "Podcasts"));
    assert_eq!((feed.facets[3].id.as_str(), feed.facets[3].label.as_str()), ("audiobooks-chip", "Audiobooks"));
}

#[test]
fn home_rejects_error_payload_and_missing_sections() {
    assert!(parse_home(&json!({"data": {"home": {"__typename": "GenericError"}}})).is_err());
    assert!(parse_home(&json!({"data": {"home": {"homeChips": []}}})).is_err());
    let mut body = home_fixture();
    body["data"]["home"]["sectionContainer"]["sections"]["items"][0]["sectionItems"] = Value::Null;
    assert!(parse_home(&body).is_err());
}

#[test]
fn home_keeps_valid_cards_beside_local_and_restricted_items() {
    let mut body = home_fixture();
    let cards = body["data"]["home"]["sectionContainer"]["sections"]["items"][0]["sectionItems"]["items"].as_array_mut().unwrap();
    cards.extend([
        json!({"uri": "spotify:local:example", "content": {"__typename": "TrackResponseWrapper", "data": {"__typename": "Track"}}}),
        json!({"uri": "spotify:track:0000000000000000000003", "content": {"__typename": "TrackResponseWrapper", "data": {"__typename": "RestrictedContent"}}}),
    ]);
    assert_eq!(parse_home(&body).unwrap(), parse_home(&home_fixture()).unwrap());
}

#[test]
fn library_album_with_wrapper_uri_makes_a_playable_tile() {
    let body = json!({
        "__typename": "AlbumResponseWrapper", "_uri": "spotify:album:0000000000000000000002",
        "data": {"__typename": "Album", "name": "Saved Album", "artists": {"items": [{"profile": {"name": "Example Artist"}}]}}
    });
    let tile = parse_item(&body, &Value::Null).unwrap();
    assert_eq!(tile.uri, "spotify:album:0000000000000000000002");
    assert_eq!(tile.name, "Saved Album");
    assert_eq!(tile.subtitle.as_deref(), Some("Example Artist"));
}

#[test]
fn album_tracks_preserve_matching_metadata() {
    let body = serde_json::from_str(include_str!("album.json")).unwrap();
    let (total, items) = album_page(&body).unwrap();
    assert_eq!(total, 1);
    let track = parse_track(&items[0]).unwrap();
    assert_eq!(track.name, "Example Song");
    assert_eq!(track.artists, ["Example Artist"]);
    assert_eq!(track.duration, Some(198));
}

fn playlist_fixture() -> Value {
    serde_json::from_str(include_str!("playlist.json")).unwrap()
}

fn playlist_source() -> TrackSource {
    TrackSource::Playlist("0000000000000000000010".to_owned())
}

/// The playlist fixture's second and last page: one song, at offset 2.
fn playlist_second_page(uri: &str) -> Value {
    json!({"content": {"totalCount": 3, "items": [{"itemV2": {"data": {
        "__typename": "Track", "uri": uri, "name": "Third Song",
        "artists": {"items": [{"profile": {"name": "Third Artist"}}]},
        "albumOfTrack": {"name": "Third Album"}, "trackDuration": {"totalMilliseconds": 99000}
    }}}]}})
}

fn names(list: &Listing) -> Vec<(usize, &str)> {
    list.tracks.iter().map(|t| (t.offset, t.track.name.as_str())).collect()
}

#[test]
fn a_playlist_page_reads_its_owner_cover_and_count_and_keeps_each_songs_place() {
    let list = listing(&playlist_source(), &playlist_fixture()).unwrap();
    assert_eq!(list.info, ListInfo {
        name: Some("Example Mix".into()),
        byline: Some("Example Curator".into()),
        description: Some("Songs for a quiet evening".into()),
        art: Some("https://example.invalid/mix-640".into()),
    });
    assert_eq!(list.total, 3);
    // The episode it can't play is left out; the songs after it keep their place.
    assert_eq!(names(&list), [(0, "First Song")]);
    let first = &list.tracks[0];
    assert_eq!((first.album.as_deref(), first.track.artists.as_slice(), first.track.duration), (Some("First Album"), &["First Artist".to_owned()][..], Some(201)));
    assert_eq!(list.next, Some(2));
    let (more, next) = listed(&playlist_source(), &playlist_second_page("spotify:track:0000000000000000000013"), 2).unwrap();
    assert_eq!(more.iter().map(|t| (t.offset, t.track.name.as_str(), t.album.as_deref())).collect::<Vec<_>>(), [(2, "Third Song", Some("Third Album"))]);
    assert_eq!(next, None);
}

#[test]
fn an_album_page_reads_its_artists_and_biggest_cover() {
    let source = TrackSource::Album("spotify:album:0000000000000000000002".to_owned());
    let list = listing(&source, &serde_json::from_str(include_str!("album.json")).unwrap()).unwrap();
    assert_eq!(list.info.name.as_deref(), Some("Example Album"));
    assert_eq!(list.info.byline.as_deref(), Some("Example Artist, Guest Artist"));
    assert_eq!(list.info.art.as_deref(), Some("https://example.invalid/album-640"));
    assert_eq!((list.total, list.next), (1, None));
}

#[test]
fn liked_songs_read_the_album_inside_each_songs_wrapper() {
    let body = json!({"totalCount": 1, "items": [{"track": {"_uri": "spotify:track:0000000000000000000021", "data": {
        "name": "Liked Song", "artists": {"items": [{"profile": {"name": "Liked Artist"}}]},
        "albumOfTrack": {"name": "Liked Album"}, "duration": {"totalMilliseconds": 150000}
    }}}]});
    let list = listing(&TrackSource::Liked, &body).unwrap();
    assert_eq!(list.info, ListInfo::default());
    assert_eq!(list.tracks[0].album.as_deref(), Some("Liked Album"));
    assert_eq!(list.tracks[0].track.uri.as_deref(), Some("spotify:track:0000000000000000000021"));
}

#[test]
fn a_page_short_of_its_count_with_nothing_on_it_is_an_error() {
    let body = json!({"content": {"totalCount": 5, "items": []}});
    assert!(listed(&playlist_source(), &body, 2).is_err());
}

#[test]
fn a_list_fetches_each_later_page_once_and_keeps_them_while_its_first_page_stays_the_same() {
    let now = Instant::now();
    let mut slot = ListSlot::default();
    assert!(slot.ask_more(false).is_none(), "nothing to go on from yet");
    assert!(slot.list.ask(now, Fetch::IfMissing).1);
    slot.finish(now, listing(&playlist_source(), &playlist_fixture()), false);
    assert!(!slot.list.ask(now, Fetch::IfMissing).1, "kept");
    let page = slot.ask_more(false).unwrap();
    assert_eq!(page.1, 2);
    assert_eq!(slot.ask_more(false), None, "one already on its way");
    assert!(slot.state().more);
    slot.finish_more(page, listed(&playlist_source(), &playlist_second_page("spotify:track:0000000000000000000013"), 2));
    let shown = slot.state();
    assert_eq!(names(&shown.list.unwrap().unwrap()), [(0, "First Song"), (2, "Third Song")]);
    assert!(!shown.more);
    assert_eq!(slot.ask_more(false), None, "all here");

    // Visited again: the first page hasn't changed, so the later one stays.
    assert!(slot.list.ask(now + TTL, Fetch::IfStale).1);
    slot.finish(now + TTL, listing(&playlist_source(), &playlist_fixture()), true);
    assert_eq!(names(&slot.state().list.unwrap().unwrap()).len(), 2);
    // It has: only what came now.
    let mut changed = playlist_fixture();
    changed["content"]["items"][0]["itemV2"]["data"]["uri"] = json!("spotify:track:0000000000000000000099");
    assert!(slot.list.ask(now + TTL, Fetch::Now).1);
    slot.finish(now + TTL, listing(&playlist_source(), &changed), false);
    let list = slot.state().list.unwrap().unwrap();
    assert_eq!((names(&list), list.next), (vec![(0, "First Song")], Some(2)));
}

/// A slot showing the fixture's first page and its second (offsets 0 and 2).
fn two_pages(now: Instant) -> ListSlot {
    let mut slot = ListSlot::default();
    slot.list.ask(now, Fetch::IfMissing);
    slot.finish(now, listing(&playlist_source(), &playlist_fixture()), false);
    let page = slot.ask_more(false).unwrap();
    slot.finish_more(page, listed(&playlist_source(), &playlist_second_page("spotify:track:0000000000000000000013"), 2));
    slot
}

#[test]
fn reloading_a_list_drops_its_later_pages_even_when_its_first_page_is_the_same() {
    let now = Instant::now();
    let mut slot = two_pages(now);
    assert!(slot.ask(now + TTL, Fetch::IfStale));
    assert!(!slot.ask(now + TTL, Fetch::Now));
    slot.finish(now + TTL, listing(&playlist_source(), &playlist_fixture()), true);
    let list = slot.state().list.unwrap().unwrap();
    // The second page may have changed since: it's fetched again, not shown as it was.
    assert_eq!((names(&list), list.next), (vec![(0, "First Song")], Some(2)));
}

#[test]
fn revisiting_a_list_drops_a_track_that_became_unavailable() {
    let now = Instant::now();
    let mut initial = playlist_fixture();
    initial["content"]["items"][1] = playlist_second_page("spotify:track:0000000000000000000012")["content"]["items"][0].clone();
    let mut slot = ListSlot::default();
    assert!(slot.ask(now, Fetch::IfMissing));
    slot.finish(now, listing(&playlist_source(), &initial), false);
    let page = slot.ask_more(false).unwrap();
    slot.finish_more(page, listed(&playlist_source(), &playlist_second_page("spotify:track:0000000000000000000013"), 2));
    assert!(slot.ask(now + TTL, Fetch::IfStale));
    slot.finish(now + TTL, listing(&playlist_source(), &playlist_fixture()), true);
    let list = slot.state().list.unwrap().unwrap();
    assert_eq!((names(&list), list.next), (vec![(0, "First Song")], Some(2)));
}

#[test]
fn a_later_page_asked_for_before_a_reload_neither_fails_nor_joins_the_reloaded_list() {
    let now = Instant::now();
    for fails in [false, true] {
        let mut slot = ListSlot::default();
        slot.list.ask(now, Fetch::IfMissing);
        slot.finish(now, listing(&playlist_source(), &playlist_fixture()), false);
        let old = slot.ask_more(false).unwrap();
        // Reloaded meanwhile: its second page starts at 2 again.
        assert!(slot.list.ask(now, Fetch::Now).1);
        slot.finish(now, listing(&playlist_source(), &playlist_fixture()), false);
        // Its own second page is asked for while the old one is still on its way.
        let new = slot.ask_more(false).unwrap();
        let outcome = if fails { Err(anyhow::anyhow!("offline")) } else { listed(&playlist_source(), &playlist_second_page("spotify:track:0000000000000000000077"), 2) };
        slot.finish_more(old, outcome);
        let state = slot.state();
        assert_eq!(names(&state.list.unwrap().unwrap()), [(0, "First Song")], "fails: {fails}");
        assert_eq!((state.more, state.more_failed), (true, None), "fails: {fails}");
        slot.finish_more(new, listed(&playlist_source(), &playlist_second_page("spotify:track:0000000000000000000013"), 2));
        let list = slot.state().list.unwrap().unwrap();
        assert_eq!(list.tracks.last().and_then(|t| t.track.uri.as_deref()), Some("spotify:track:0000000000000000000013"), "fails: {fails}");
    }
}

#[test]
fn a_reload_forgets_a_later_page_that_failed_before_it() {
    let now = Instant::now();
    let mut slot = ListSlot::default();
    slot.list.ask(now, Fetch::IfMissing);
    slot.finish(now, listing(&playlist_source(), &playlist_fixture()), false);
    let page = slot.ask_more(false).unwrap();
    slot.finish_more(page, Err(anyhow::anyhow!("offline")));
    slot.list.ask(now, Fetch::Now);
    slot.finish(now, listing(&playlist_source(), &playlist_fixture()), false);
    assert_eq!(slot.state().more_failed, None);
}

#[test]
fn a_later_page_that_failed_is_asked_for_again_only_on_retry() {
    let now = Instant::now();
    let mut slot = ListSlot::default();
    slot.list.ask(now, Fetch::IfMissing);
    slot.finish(now, listing(&playlist_source(), &playlist_fixture()), false);
    let page = slot.ask_more(false).unwrap();
    slot.finish_more(page, Err(anyhow::anyhow!("offline")));
    assert_eq!(slot.state().more_failed.as_deref(), Some("offline"));
    assert_eq!(slot.ask_more(false), None);
    assert_eq!(slot.ask_more(true), Some(page));
    assert_eq!(slot.state().more_failed, None);
}

#[tokio::test]
async fn playing_from_a_song_starts_at_its_page_and_goes_on_in_order() {
    let asked = std::sync::Mutex::new(Vec::new());
    let asked_ref = &asked;
    // Seven songs, two to a page; the one at 4 can't be read.
    let tracks = paged(3, |offset| async move {
        asked_ref.lock().unwrap().push(offset);
        let page: Vec<_> = (offset..(offset + 2).min(7)).filter(|&n| n != 4).map(song).collect();
        Ok((7, (offset + 2).min(7) - offset, page))
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    resolve_batches(tracks, None, |t| async move { Ok(Some(YtTrack { id: t.name, ..Default::default() })) }, |batch| {
        tx.send(batch.into_iter().map(|t| t.id).collect::<Vec<_>>()).unwrap();
        std::future::ready(Ok(()))
    }).await.unwrap();
    assert_eq!(*asked.lock().unwrap(), [3, 5]);
    assert_eq!(rx.try_recv().unwrap(), ["3", "5", "6"]);
    assert!(rx.try_recv().is_err());
}

fn picked_song(n: usize) -> Track {
    Track { uri: Some(format!("spotify:track:{n:022}")), ..song(n) }
}

/// What `tracks` played from `pick` publish, and how it ends; `found`: which songs YouTube
/// Music has.
async fn play_from(tracks: Vec<Track>, pick: &Pick, found: impl Fn(&str) -> bool) -> (Vec<String>, Result<()>) {
    let published = std::sync::Mutex::new(Vec::new());
    let result = resolve_batches(stream::iter(tracks.into_iter().map(Ok)), Some(pick), |t| {
        let hit = found(&t.name).then(|| YtTrack { id: t.name, ..Default::default() });
        std::future::ready(Ok(hit))
    }, |batch| {
        published.lock().unwrap().extend(batch.into_iter().map(|t| t.id));
        std::future::ready(Ok(()))
    }).await;
    (published.into_inner().unwrap(), result)
}

fn pick(n: usize) -> Pick {
    Pick { offset: n, uri: picked_song(n).uri }
}

#[tokio::test]
async fn a_picked_song_no_longer_where_it_was_plays_nothing_and_says_it_moved() {
    // The list changed: at the picked song's place is another one now.
    let (published, result) = play_from(vec![picked_song(8), picked_song(9)], &pick(3), |_| true).await;
    assert!(published.is_empty(), "played {published:?}");
    assert_eq!(result.unwrap_err().downcast_ref::<Refused>(), Some(&Refused::Moved));
    // Still there: it plays first.
    let (published, result) = play_from(vec![picked_song(3), picked_song(4)], &pick(3), |_| true).await;
    assert_eq!((published, result.is_ok()), (vec!["3".to_owned(), "4".to_owned()], true));
}

#[tokio::test]
async fn a_picked_song_removed_from_the_end_reports_that_it_moved() {
    let (published, result) = play_from(Vec::new(), &pick(3), |_| true).await;
    assert!(published.is_empty());
    assert_eq!(result.unwrap_err().downcast_ref::<Refused>(), Some(&Refused::Moved));
}

#[tokio::test]
async fn a_picked_song_youtube_music_lacks_plays_nothing_but_later_ones_it_lacks_are_skipped() {
    let (published, result) = play_from(vec![picked_song(3), picked_song(4)], &pick(3), |n| n != "3").await;
    assert!(published.is_empty(), "played {published:?}");
    assert_eq!(result.unwrap_err().downcast_ref::<Refused>(), Some(&Refused::NotFound));
    let (published, result) = play_from((3..=5).map(picked_song).collect(), &pick(3), |n| n != "4").await;
    assert_eq!((published, result.is_ok()), (vec!["3".to_owned(), "5".to_owned()], true));
}

#[test]
fn station_resolves_to_a_playlist() {
    let station = json!({"total": 1, "mediaItems": [{"uri": "spotify:playlist:0000000000000000000001"}]});
    assert_eq!(station_playlist(&station).unwrap(), "0000000000000000000001");
}

fn song(n: usize) -> Track {
    Track { name: n.to_string(), artists: vec!["Artist".to_owned()], local: false, art: None, duration: None, uri: None }
}

#[tokio::test]
async fn queue_publishes_the_first_batch_before_later_searches_finish_in_order() {
    let later = tokio::sync::Notify::new();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let later_ref = &later;
    let search = resolve_batches(stream::iter((1..=7).map(|n| Ok(song(n)))), None, |t| async move {
        if t.name == "5" {
            later_ref.notified().await;
        }
        Ok(Some(YtTrack { id: t.name, ..Default::default() }))
    }, |tracks| {
        tx.send(tracks.into_iter().map(|t| t.id).collect::<Vec<_>>()).unwrap();
        std::future::ready(Ok(()))
    });
    futures_util::pin_mut!(search);
    assert!(poll(search.as_mut()).is_pending());
    assert_eq!(rx.try_recv().unwrap(), ["1", "2", "3", "4"]);
    later.notify_one();
    assert!(matches!(poll(search.as_mut()), std::task::Poll::Ready(Ok(()))));
    assert_eq!(rx.try_recv().unwrap(), ["5", "6", "7"]);
}

#[tokio::test]
async fn superseding_the_queue_receiver_drops_the_in_flight_search() {
    let (old_tx, old_rx) = tokio::sync::mpsc::channel::<QueueUpdate>(1);
    let (new_tx, new_rx) = tokio::sync::mpsc::channel::<QueueUpdate>(1);
    let mut selected = Some(old_rx);
    let (finished, mut dropped) = tokio::sync::oneshot::channel::<()>();
    let resolve = until_closed(&old_tx, async {
        resolve_batches(stream::iter([Ok(song(1))]), None, |_| async {
            let _in_flight = &finished;
            std::future::pending().await
        }, |_| async { panic!("the old resolve published") }).await.unwrap();
        drop(finished);
    });
    futures_util::pin_mut!(resolve);
    assert!(poll(resolve.as_mut()).is_pending());
    drop(selected.replace(new_rx).unwrap());
    assert!(poll(resolve.as_mut()).is_ready());
    assert!(matches!(dropped.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Closed)));
    assert!(!new_tx.is_closed());
}

#[tokio::test]
#[ignore = "live Spotify wire contract"]
async fn dashboard_live_anonymous() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("ytm-spotify-home-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir)?;
    let result = async {
        let language = std::env::var("YTM_SPOTIFY_TEST_LANGUAGE").unwrap_or_else(|_| "en".to_owned());
        let client = Arc::new(Client::connect_with_language(None, &dir, language).await?);
        let feed = client.home("").await?;
        println!("Anonymous Spotify home: {} facet(s), {} section(s)", feed.facets.len(), feed.sections.len());
        for section in &feed.sections {
            println!("{}: {} item(s)", section.title.as_deref().unwrap_or("(untitled)"), section.items.len());
        }
        for kind in [ItemKind::Playlist, ItemKind::Album] {
            let Some(item) = feed.sections.iter().flat_map(|s| &s.items).find(|i| i.kind == kind) else { continue };
            let source = TrackSource::of(&item.uri, || std::future::ready(Ok(client.clone()))).await?;
            let body = source.fetch(&client, 0, LIBRARY_PAGE).await?;
            let list = listing(&source, &body)?;
            println!("{kind:?} page: {:?}, {} of {} song(s), next {:?}", list.info, list.tracks.len(), list.total, list.next);
            for t in list.tracks.iter().take(3) {
                println!("  {} {} / {} / {:?} / {:?}s", t.offset, t.track.name, t.track.artist_line(), t.album, t.track.duration);
            }
        }
        if let Some(song) = feed.sections.iter().flat_map(|s| &s.items).find(|i| i.kind == ItemKind::Track) {
            let uri = song.uri.replacen("spotify:", "spotify:station:", 1);
            println!("Anonymous Spotify track radio: {} track(s) resolved", item_tracks(&uri, None, || std::future::ready(Ok(client.clone()))).try_collect::<Vec<_>>().await?.len());
        }
        Ok(())
    }.await;
    std::fs::remove_dir_all(&dir)?;
    result
}

#[tokio::test]
#[ignore = "requires a saved Spotify sign-in"]
async fn dashboard_live_signed_in() -> Result<()> {
    let app_dir = directories::ProjectDirs::from("", "", "ytm-rs").context("No application data directory")?;
    let app_dir = app_dir.data_dir();
    ensure!(!crate::proxy::init(app_dir), "The app's saved proxy configuration is invalid");
    let cookie = crate::vault::get(crate::transfer::VAULT, app_dir).context("Sign in to Spotify in the app first")?;
    let client = Arc::new(Client::connect(Some(&String::from_utf8(cookie)?), app_dir).await?);
    let feed = client.home("").await?;
    for facet in feed.facets.iter().filter(|f| !f.id.is_empty()) {
        println!("Facet {}: {} section(s)", facet.id, client.home(&facet.id).await?.sections.len());
    }
    let tiles = client.library_tiles().await?;
    println!("Signed-in Spotify home: {} facet(s), {} section(s), {} library tile(s)", feed.facets.len(), feed.sections.len(), tiles.len());
    for kind in [ItemKind::Playlist, ItemKind::LikedSongs, ItemKind::Album, ItemKind::Artist] {
        println!("{kind:?}: {} tile(s)", tiles.iter().filter(|t| t.kind == kind).count());
    }
    let cards: Vec<_> = feed.sections.iter().flat_map(|s| &s.items).collect();
    for (description, item) in [
        ("playlist or mix", cards.iter().copied().find(|i| i.kind == ItemKind::Playlist)),
        ("album", tiles.iter().find(|i| i.kind == ItemKind::Album)),
        ("radio playlist", cards.iter().copied().find(|i| i.kind == ItemKind::Station && i.uri.starts_with("spotify:playlist:"))),
        ("station URI", cards.iter().copied().find(|i| i.uri.starts_with("spotify:station:"))),
    ] {
        if let Some(item) = item {
            println!("{description}: {} Spotify track(s) resolved", item_tracks(&item.uri, None, || std::future::ready(Ok(client.clone()))).try_collect::<Vec<_>>().await?.len());
        } else {
            println!("{description}: no candidate in this account's response");
        }
    }
    Ok(())
}
