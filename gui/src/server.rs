//! When the server is in this program: `athen serve`, or a folder opened in the window.
use crate::State;
use crate::link::Link;
use crate::trust;
use athen_core::Athen;
use rune::{FileDialogOptions, Tx};
use std::io::IsTerminal;
use std::path::Path;

const PORT: u16 = 4242;

/// `athen serve folder [port]`: the server alone, until it is stopped.
pub fn serve(args: &[String]) -> Result<(), String> {
    let usage = "usage: athen serve folder [port]";
    let folder = args.first().ok_or(usage)?;
    let port = args.get(1).map_or(Ok(PORT), |p| p.parse()).map_err(|_| usage)?;
    let athen = Athen::open(Path::new(folder), port).map_err(|e| e.to_string())?;
    if !athen.has_api_key() {
        // Shown to someone who is there to read it, never written in the logs of a service.
        if !std::io::stdout().is_terminal() {
            return Err(format!("this project has no API key yet: make one with \"athen key {folder}\""));
        }
        key(&args[..1])?;
    }
    athen.check_programs();
    println!("Athen is running at {}", athen.address());
    // Ctrl+C, or the service manager: the agents are stopped too, with their commands.
    let (stop, stopped) = std::sync::mpsc::channel();
    ctrlc::set_handler(move || _ = stop.send(())).map_err(|e| e.to_string())?;
    let _ = stopped.recv();
    athen.close();
    Ok(())
}

/// `athen key folder`: a new API key for the server of this project. It works at once, and the old
/// one no longer does. It is shown here only, never in what the server writes.
pub fn key(args: &[String]) -> Result<(), String> {
    let folder = args.first().ok_or("usage: athen key folder")?;
    eprintln!("The API key of this project, for the programs that use its server:");
    println!("{}", Athen::new_api_key(Path::new(folder)).map_err(|e| e.to_string())?);
    eprintln!("Athen cannot show it again. If you lose it, \"athen key {folder}\" makes a new one.");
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
    /// Open the project of a folder, if the user trusts it.
    pub fn open(&mut self, folder: &Path) {
        self.notice.clear();
        if trust::has(folder) {
            self.start(folder);
        } else {
            self.doubtful = Some(folder.into());
        }
    }

    pub fn trust(&mut self) {
        if let Some(folder) = self.doubtful.take() {
            self.start(&folder);
        }
    }

    /// Start a server in this program for the project of a folder, and connect to it.
    fn start(&mut self, folder: &Path) {
        match Athen::open(folder, 0) {
            Ok(athen) => {
                trust::keep(folder);
                athen.check_programs();
                let link = Link { address: athen.address().into(), key: athen.window_key().into() };
                // Closed from a terminal or by the system, and not from its window.
                let same = athen.clone();
                let _ = ctrlc::set_handler(move || {
                    same.close();
                    std::process::exit(0);
                });
                self.close = Some(Box::new(move || athen.close()));
                self.connect(link);
            }
            Err(e) => self.notice = format!("Cannot open {}: {e}", folder.display()),
        }
    }
}
