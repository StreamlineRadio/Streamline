//! The example of the SDK that reads and writes files, `sdk/examples/song-list`, installed like a user
//! does it.

use std::fs;

use streamline_test_module::{SONG_LIST_MANIFEST, SONG_LIST_MESSAGES, SONG_LIST_WASM};

use super::files_and_connections::{link_to_folder, with_slashes};
use super::folders::of_alice;
use super::*;

const SONG_LIST: &str = "com.example.song-list";
const LIST: &str = "Streamline songs.txt";

impl Rig {
    fn install_song_list(&self) {
        let messages =
            SONG_LIST_MESSAGES.map(|(name, content)| (format!("ui/messages/{name}"), content));
        let messages = messages
            .each_ref()
            .map(|(name, content)| (&**name, *content));
        self.open_package(SONG_LIST_MANIFEST, SONG_LIST_WASM, &messages);
        wait_until("it shows a message", || !self.messages().is_empty());
    }
}

#[test]
fn it_writes_the_songs_in_the_music_folder_to_a_file_in_the_documents() {
    let rig = Rig::without_plugins(SONG_LIST, "nl", of_alice);
    let home = rig.folder.path().join("alice");
    let (music, documents) = (home.join("Music"), home.join("Documents"));
    let other_disk = tempfile::tempdir().unwrap();
    let archive = music.join("Archive");
    for folder in ["Live/2026", "Zydeco"] {
        fs::create_dir_all(music.join(folder)).unwrap();
    }
    link_to_folder(other_disk.path(), &archive);
    link_to_folder(&music, &other_disk.path().join("round-again"));
    for song in ["b.mp3", "a.FLAC", "Live/2026/c.opus"] {
        fs::write(music.join(song), "").unwrap();
    }
    fs::write(music.join("cover.jpg"), "").unwrap();
    fs::write(other_disk.path().join("old.wav"), "").unwrap();
    fs::write(documents.join(LIST), "the list of yesterday").unwrap();

    rig.install_song_list();

    let expected = ["Archive/old.wav", "Live/2026/c.opus", "a.FLAC", "b.mp3"];
    let expected = expected.map(|song| format!("{}/{song}\n", with_slashes(&music)));
    let list = fs::read_to_string(documents.join(LIST)).unwrap();
    assert_eq!(list, expected.concat());
    let message = format!("4 nummers staan nu in {}/{LIST}", with_slashes(&documents));
    assert_eq!(rig.messages(), [(message, 0)]);
    let files = fs::read_dir(&documents).unwrap().count();
    assert_eq!(files, 1, "only the list");
}

#[test]
fn it_says_why_there_is_no_list() {
    let rig = Rig::without_plugins(SONG_LIST, "en", of_alice);
    let documents = rig.folder.path().join("alice").join("Documents");
    fs::remove_dir(documents).unwrap();

    rig.install_song_list();

    let expected = "There is no list, because this computer has no folder for documents.";
    assert_eq!(rig.messages(), [(expected.to_owned(), 0)]);
}
