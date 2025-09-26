extern crate mpd;
extern crate reqwest;
extern crate url;

use mpd::Client;
use rust_fuzzy_search::fuzzy_compare;
use serde_derive::Deserialize;
use serde_derive::Serialize;
use std::fs::File;
use std::io::copy;
use std::path::PathBuf;
use std::thread;
use std::time;
use url::form_urlencoded;

#[derive(Debug, PartialEq, Default)]
struct AlbumInfo {
    name: String,
    artist: String,
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItunesResponseBody {
    result_count: u64,
    results: Vec<ItunesResult>,
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItunesResult {
    artist_name: String,
    collection_name: String,
    collection_censored_name: String,
    artwork_url100: String,
}

// BUG: When album ends "No artwork found" is printed to STDOUT
fn main() {
    // TODO: MPD connection url should be user configurable
    let mut mpd_connection = get_mpd_connection("127.0.0.1:6600");

    // TODO: System folders url should be user configurable
    // IDEA: Make these $HOME relative paths?
    const ART_FOLDER: &str = "/home/lucas/Music/.art/";
    const SYM_FOLDER: &str = "/home/lucas/.cache/";

    let sym_path: PathBuf = PathBuf::from(format!("{}/albumart", SYM_FOLDER));
    let tmp_path: PathBuf = PathBuf::from(format!("{}/.albumart_tmp", SYM_FOLDER));

    loop {
        let album: AlbumInfo = wait_for_new_album(&mut mpd_connection);
        let image_path: &PathBuf = &PathBuf::from(format!(
            "{}{}/{}.jpg",
            &ART_FOLDER, &album.artist, &album.name
        ));
        let folder_path: PathBuf = PathBuf::from(format!("{}{}/", &ART_FOLDER, &album.artist));

        // Download art if it doesn't exist
        if !image_path.exists() {
            // Create artist folder if it doesn't exist
            if !folder_path.exists() {
                match std::fs::create_dir(folder_path) {
                    Ok(_) => match get_artwork_url(&album) {
                        Some(url) => download_art(url, image_path),
                        None => println!("No artwork found"),
                    },
                    Err(error) => println!("Failed to create directory: {}", error),
                }
            } else {
                match get_artwork_url(&album) {
                    Some(url) => download_art(url, image_path),
                    None => println!("No artwork found"),
                }
            }
        }
        if image_path.exists() {
            update_symlink(&image_path, &sym_path, &tmp_path)
        }
    }
}

fn get_mpd_connection(address: &str) -> mpd::Client {
    const MAX_FAILURES: u8 = 5;
    const WAIT_TIME: time::Duration = time::Duration::from_millis(5000);
    let mut failed_attempts: u8 = 0;

    loop {
        match Client::connect(address) {
            Ok(client) => return client,
            Err(error) => {
                if failed_attempts > MAX_FAILURES {
                    panic!("Could not connect to MPD: {}", error);
                }
                thread::sleep(WAIT_TIME);
                failed_attempts += 1;
                continue;
            }
        };
    }
}

fn get_artwork_url(album: &AlbumInfo) -> Option<String> {
    let search_term = format!("{} {}", album.artist, album.name);
    let encoded_search_term: String =
        form_urlencoded::byte_serialize(search_term.as_bytes()).collect();
    let url: String = format!(
        "https://itunes.apple.com/search?term={}&country=us&entity=album&limit=25",
        encoded_search_term
    );

    let mut response: ItunesResponseBody = match reqwest::blocking::get(&url) {
        Ok(response) => match response.json::<ItunesResponseBody>() {
            Ok(json) => json,
            Err(error) => panic!("Could not decode response body: {}", error),
        },
        Err(error) => panic!("Could not connect to itunes for album art: {}", error),
    };

    let mut artwork_url = String::default();
    for res in response.results.iter_mut() {
        let tmp = AlbumInfo {
            name: res.collection_name.to_string(),
            artist: res.artist_name.to_string(),
        };

        if tmp.name.to_lowercase() == *album.name.to_lowercase()
            && tmp.artist.to_lowercase() == *album.artist.to_lowercase()
        {
            artwork_url = res.artwork_url100.to_string();
            break;
        }

        let artist_score = fuzzy_compare(&tmp.artist.to_lowercase(), &album.artist.to_lowercase());
        let album_score = fuzzy_compare(&tmp.name.to_lowercase(), &album.name.to_lowercase());
        if artist_score >= 0.85 && album_score >= 0.85 {
            artwork_url = res.artwork_url100.to_string();
            break;
        }

        if tmp.name.to_lowercase() == *album.name.to_lowercase() && tmp.artist.to_lowercase() == ""
        {
            artwork_url = res.artwork_url100.to_string();
            break;
        }
    }

    if artwork_url == String::default() {
        return None;
    } else {
        return Some(artwork_url.replace("100x100bb", "10000x10000-900"));
    }
}

fn download_art(url: String, path: &PathBuf) {
    match reqwest::blocking::get(&url) {
        Ok(mut response) => {
            let mut file = File::create(path).expect("Fail to create file");
            copy(&mut response, &mut file).expect("Failed to save file");
        }
        Err(error) => println!("Failed to download art: {}", error),
    };
}

fn update_symlink(from: &PathBuf, to: &PathBuf, tmp: &PathBuf) {
    let _ = std::os::unix::fs::symlink(&from, &tmp);
    let _ = std::fs::rename(&tmp, &to);
}

fn mpd_status_get_song_id(mpd_status: &mpd::Status) -> mpd::song::Id {
    match mpd_status.song {
        Some(song) => song.id,
        None => mpd::song::Id::default(),
    }
}

fn mpd_state_is_active(mpd_state: mpd::status::State) -> bool {
    mpd_state == mpd::status::State::Play || mpd_state == mpd::status::State::Pause
}

fn get_active_song(mpd_status: &mpd::Status) -> mpd::song::Id {
    if mpd_state_is_active(mpd_status.state) {
        mpd_status_get_song_id(mpd_status)
    } else {
        mpd::song::Id::default()
    }
}

fn get_active_album_info(mpd_connection: &mut mpd::Client) -> AlbumInfo {
    let mut album: AlbumInfo = AlbumInfo::default();
    let song: mpd::Song = match mpd_connection.currentsong() {
        Ok(some_song) => match some_song {
            None => mpd::Song::default(),
            Some(song) => song,
        },
        Err(_) => panic!("Failed to get song"),
    };

    for tag in song.tags {
        if "Album" == tag.0 {
            album.name = tag.1
        } else if "AlbumArtist" == tag.0 {
            album.artist = tag.1
        }
    }
    if album.artist == "" {
        album.artist = match song.artist {
            None => "".to_string(),
            Some(artist) => artist,
        }
    }
    return album;
}

fn wait_for_new_song(mpd_connection: &mut mpd::Client) {
    let mpd_status: mpd::Status = match mpd_connection.status() {
        Ok(status) => status,
        Err(error) => panic!("Failed to get status: {:?}", error),
    };

    let old_song: mpd::song::Id = get_active_song(&mpd_status);
    let mut new_song: mpd::song::Id;

    loop {
        let mpd_status: mpd::Status = match mpd_connection.status() {
            Ok(status) => status,
            Err(error) => panic!("Failed to get status: {:?}", error),
        };
        new_song = get_active_song(&mpd_status);
        if new_song != old_song {
            break;
        }
    }
}

fn wait_for_new_album(mpd_connection: &mut mpd::Client) -> AlbumInfo {
    let old_album: AlbumInfo = get_active_album_info(mpd_connection);
    let mut new_album: AlbumInfo;

    loop {
        wait_for_new_song(mpd_connection);
        new_album = get_active_album_info(mpd_connection);
        if new_album != old_album {
            break;
        }
    }
    return new_album;
}
