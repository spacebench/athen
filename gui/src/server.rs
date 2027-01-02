//! When the server is in this program: `athen serve`, or a folder opened in the window.
use crate::State;
use crate::link::Link;
use athen_core::{Athen, PageFile};
use rune::{FileDialogOptions, Tx};
use std::path::Path;

/// The web page, made by `web.sh`.
const PAGE: &[PageFile] = include!(concat!(env!("OUT_DIR"), "/page.rs"));
const PORT: u16 = 4242;

/// `athen serve folder [port]`: the server alone, until it is stopped.
pub fn serve(args: &[String]) -> Result<(), String> {
    let usage = "usage: athen serve folder [port]";
    let folder = args.first().ok_or(usage)?;
    let port = args.get(1).map_or(Ok(PORT), |p| p.parse()).map_err(|_| usage)?;
    let athen = Athen::open(Path::new(folder), port, PAGE).map_err(|e| e.to_string())?;
    athen.check_programs();
    println!("Athen is running. Open this link in Athen{}:", if PAGE.is_empty() { "" } else { ", or in a browser" });
    println!("{}", athen.link());
    println!("It gives every right in this project: keep it for yourself.");
    loop {
        std::thread::park();
    }
}

pub fn choose_folder(_: &mut State, tx: &mut Tx) {
    tx.open_folder(FileDialogOptions::default(), |s: &mut State, answer, _| match answer {
        Ok(Some(folder)) => s.open(&folder),
        Ok(None) => {}
        Err(e) => s.notice = e.0,
    });
}

impl State {
    /// From the command line: a folder, or the link of a server.
    pub fn open_or_connect(&mut self, place: &str) {
        match Link::parse(place).filter(|_| place.starts_with("http")) {
            Some(link) => self.connect(link),
            None => self.open(Path::new(place)),
        }
    }

    /// Start a server in this program for the project of a folder, and connect to it.
    fn open(&mut self, folder: &Path) {
        match Athen::open(folder, 0, PAGE) {
            Ok(athen) => {
                athen.check_programs();
                self.connect(Link::parse(&athen.link()).expect("the server gives a link"));
                self.close = Some(Box::new(move || athen.close()));
            }
            Err(e) => self.notice = format!("Cannot open {}: {e}", folder.display()),
        }
    }
}
