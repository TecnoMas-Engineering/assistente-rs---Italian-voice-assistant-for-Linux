// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TecnoMas Engineering (Riccardo Masiero)

use crate::audio_filter;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Station {
    name: String,
    url: String,
}

/// Ultima stazione riprodotta con successo (nome, url), per poterla
/// aggiungere ai preferiti su richiesta ("metti questa radio tra i
/// preferiti") senza doverla ripetere a voce.
static CURRENT_STATION: OnceLock<Mutex<Option<(String, String)>>> = OnceLock::new();

fn set_current_station(nome: &str, url: &str) {
    let cell = CURRENT_STATION.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cell.lock() {
        *guard = Some((nome.to_string(), url.to_string()));
    }
}

fn clear_current_station() {
    if let Some(cell) = CURRENT_STATION.get() {
        if let Ok(mut guard) = cell.lock() {
            *guard = None;
        }
    }
}

/// Esito del tentativo di aggiungere una stazione ai preferiti.
pub enum EsitoPreferito {
    /// Nessuna radio in riproduzione (o mai riprodotta in questa sessione)
    /// e nessun nome di stazione riconosciuto nel comando.
    NessunaRadio,
    /// Era già presente tra i preferiti.
    GiaPresente(String),
    /// Aggiunta con successo.
    Aggiunta(String),
}

/// Path di ~/.config/assistente-rs/favradio.json, creato automaticamente
/// (assieme alla cartella) al primo salvataggio se non esiste ancora.
fn favoriti_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".config/assistente-rs/favradio.json")
}

fn load_favoriti() -> Vec<Station> {
    std::fs::read_to_string(favoriti_path())
        .ok()
        .and_then(|data| serde_json::from_str(&data).ok())
        .unwrap_or_default()
}

fn save_favoriti(lista: &[Station]) -> Result<()> {
    let path = favoriti_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(lista)?)?;
    Ok(())
}

/// Aggiunge una stazione ai preferiti in ~/.config/assistente-rs/favradio.json.
/// Se il comando nomina esplicitamente una stazione presente in
/// stations.json (es. "aggiungi radio 70 80 90 tra i preferiti"), usa
/// quella indipendentemente da cosa sta suonando ora. Altrimenti ripiega
/// sulla stazione attualmente in riproduzione ("metti questa radio...").
pub fn aggiungi_preferito(comando: &str, stations_json: &Path) -> Result<EsitoPreferito> {
    let comando_lower = comando.to_lowercase();
    let da_comando = load_stations(stations_json)
        .into_iter()
        .find(|s| !s.name.is_empty() && comando_lower.contains(&s.name.to_lowercase()));

    let (nome, url) = if let Some(s) = da_comando {
        (s.name, s.url)
    } else {
        if audio_filter::get_radio_reference().is_none() {
            return Ok(EsitoPreferito::NessunaRadio);
        }
        match CURRENT_STATION.get().and_then(|c| c.lock().ok()?.clone()) {
            Some(coppia) => coppia,
            None => return Ok(EsitoPreferito::NessunaRadio),
        }
    };

    let mut lista = load_favoriti();
    if lista.iter().any(|s| s.name.eq_ignore_ascii_case(&nome)) {
        return Ok(EsitoPreferito::GiaPresente(nome));
    }
    lista.push(Station {
        name: nome.clone(),
        url,
    });
    save_favoriti(&lista)?;
    Ok(EsitoPreferito::Aggiunta(nome))
}

fn load_stations(stations_json: &Path) -> Vec<Station> {
    File::open(stations_json)
        .ok()
        .and_then(|file| serde_json::from_reader(BufReader::new(file)).ok())
        .unwrap_or_default()
}

pub fn play_radio_stream(url: &str) -> Result<()> {
    // Ferma uno stream radio già in riproduzione, se presente, cosi'
    // non restano piu' stream sovrapposti e radio_reference punta
    // sempre a un solo processo attivo.
    stop_radio();

    let child = Command::new("ffplay")
        .args(["-nodisp", "-loglevel", "panic", url])
        .spawn()?;

    audio_filter::set_radio_reference(Some(child.id().to_string()));
    Ok(())
}

pub fn search_and_play(comando: &str, stations_json: &Path) {
    let comando_lower = comando.to_lowercase();
    for stazione in load_stations(stations_json) {
        if !stazione.name.is_empty()
            && !stazione.url.is_empty()
            && comando_lower.contains(&stazione.name.to_lowercase())
        {
            let _ = play_radio_stream(&stazione.url);
            set_current_station(&stazione.name, &stazione.url);
            if let Ok(messages) = crate::config::load_messages() {
                let msg = messages.other_messages["radio_station_opened"]
                    .as_str()
                    .unwrap_or("[missing: other_messages.radio_station_opened]")
                    .replace("{stazione}", &stazione.name);
                let _ = crate::tts::speak(&msg);
            }
            return;
        }
    }
    if let Ok(messages) = crate::config::load_messages() {
        let msg = messages.error_messages["radio_not_found"]
            .as_str()
            .unwrap_or("[missing: error_messages.radio_not_found]");
        let _ = crate::tts::speak(msg);
    }
}

pub fn stop_radio() {
    clear_current_station();
    if let Some(pid_str) = audio_filter::get_radio_reference() {
        if let Ok(pid) = pid_str.parse::<u32>() {
            let _ = Command::new("kill").arg(pid.to_string()).status();
        }
        audio_filter::set_radio_reference(None);
        return;
    }
    // fallback se non c'è un riferimento salvato (es. radio avviata prima di questa modifica)
    let _ = Command::new("pkill").arg("ffplay").status();
}

/// Marcatore messo davanti ai preferiti nel testo della lista: notes.qml lo
/// riconosce e colora di giallo quelle righe (la stellina resta visibile).
pub const MARCATORE_PREFERITO: &str = "\u{2605} ";

/// Marcatore della riga-titolo dei preferiti: notes.qml colora la riga di
/// giallo e rimuove il marcatore (non viene mostrato).
pub const MARCATORE_TITOLO_PREFERITI: &str = "\u{2606} ";

/// Restituisce la lista delle stazioni come testo formattato.
/// Con preferiti: titolo preferiti, preferiti (da favradio.json), riga
/// separatrice, intestazione "stazioni disponibili", elenco completo da
/// stations.json. Senza preferiti: solo intestazione ed elenco completo.
pub fn lista_stazioni(stations_json: &Path) -> String {
    let messaggi = crate::config::load_messages().ok();

    let intestazione = messaggi
        .as_ref()
        .and_then(|m| {
            m.other_messages["radio_list_header"]
                .as_str()
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| "[missing: other_messages.radio_list_header]".to_string());

    let titolo_preferiti = messaggi
        .as_ref()
        .and_then(|m| {
            m.other_messages["radio_favorites_header"]
                .as_str()
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| "[missing: other_messages.radio_favorites_header]".to_string());

    let mut testo = String::new();

    let preferiti = load_favoriti();
    if !preferiti.is_empty() {
        testo.push_str(MARCATORE_TITOLO_PREFERITI);
        testo.push_str(&titolo_preferiti);
        testo.push('\n');
        for p in &preferiti {
            testo.push_str(MARCATORE_PREFERITO);
            testo.push_str(&p.name);
            testo.push('\n');
        }
        testo.push_str("────────────────────\n");
    }

    testo.push_str(&intestazione);
    testo.push('\n');
    for stazione in load_stations(stations_json) {
        testo.push_str(&stazione.name);
        testo.push('\n');
    }
    testo
}
