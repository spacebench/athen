//! When the server is in this program: `athen serve`, or a folder opened in the window.
use crate::State;
use crate::link::Link;
use athen_core::{Athen, PageFile};
use rune::{FileDialogOptions, Tx};
use std::io::IsTerminal;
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
    if !athen.has_password() {
        // Shown to someone who is there to read it, never written in the logs of a service.
        if !std::io::stdout().is_terminal() {
            return Err(format!("this project has no password yet: make one with \"athen password {folder}\""));
        }
        password(&args[..1])?;
    }
    athen.check_programs();
    println!("Athen is running at {}", athen.address());
    if PAGE.is_empty() {
        println!("(this program was built without the web page: see web.sh)");
    }
    loop {
        std::thread::park();
    }
}

/// `athen password folder`: a new password for the server of this project. It works at once, and the old
/// one no longer does. It is shown here only, never in what the server writes.
pub fn password(args: &[String]) -> Result<(), String> {
    let folder = args.first().ok_or("usage: athen password folder")?;
    eprintln!("The password of this project, to type once in your browser:");
    println!("{}", Athen::new_password(Path::new(folder)).map_err(|e| e.to_string())?);
    eprintln!("Athen cannot show it again. If you lose it, \"athen password {folder}\" makes a new one.");
    Ok(())
}

pub fn choose_folder(_: &mut State, tx: &mut Tx) {
    tx.open_folder(FileDialogOptions::default(), |s: &mut State, answer, _| match answer {
        Ok(Some(folder)) => s.open(&folder),
        Ok(None) => {}
        Err(e) => s.notice = e.0,
    });
}

impl State {
    /// Start a server in this program for the project of a folder, and connect to it.
    pub fn open(&mut self, folder: &Path) {
        match Athen::open(folder, 0, PAGE) {
            Ok(athen) => {
                athen.check_programs();
                self.connect(Link::new(athen.address(), athen.window_key()).expect("the server is here"));
                self.close = Some(Box::new(move || athen.close()));
            }
            Err(e) => self.notice = format!("Cannot open {}: {e}", folder.display()),
        }
    }
}
