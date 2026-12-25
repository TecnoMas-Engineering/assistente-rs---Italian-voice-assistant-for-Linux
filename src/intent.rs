// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TecnoMas Engineering (Riccardo Masiero)

use crate::{memory, radio, speaker_id, system, tts};
use regex::Regex;
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};
use strsim::jaro_winkler;

// ─── Helper per leggere messaggi dal JSON ────────────────────────────────────

fn msg_other(messages: &Value, key: &str, replacements: &[(&str, &str)]) -> String {
    let mut s = messages["other_messages"][key]
        .as_str()
        .unwrap_or("")
        .to_string();
    for (from, to) in replacements {
        s = s.replace(from, to);
    }
    s
}

fn msg_error(messages: &Value, key: &str, replacements: &[(&str, &str)]) -> String {
    let mut s = messages["error_messages"][key]
        .as_str()
        .unwrap_or("")
        .to_string();
    for (from, to) in replacements {
        s = s.replace(from, to);
    }
    s
}

// ─── Helper JSON e testo ─────────────────────────────────────────────────────

fn bookmark_corrisponde(comando: &str, nome: &str, stopword: &[String]) -> bool {
    let comando_lower = comando.to_lowercase();
    let nome_lower = nome.to_lowercase();
    if comando_lower.contains(&nome_lower) {
        return true;
    }
    let parole_comando: Vec<&str> = comando_lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    nome_lower
        .split(|c: char| c.is_whitespace() || c == ':' || c == '-' || c == '\u{2014}')
        .map(|t| t.trim())
        .filter(|t| t.len() >= 3 && !stopword.iter().any(|s| s == t))
        .any(|token| parole_comando.contains(&token))
}

fn messaggio_casuale(arr: &Value) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let lista = arr.as_array().map(|v| v.as_slice()).unwrap_or(&[]);
    if lista.is_empty() {
        return String::new();
    }
    let idx = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as usize)
        .unwrap_or(0)
        % lista.len();
    lista[idx].as_str().unwrap_or("").to_string()
}

fn kw(messages: &Value, section: &str, key: &str) -> Vec<String> {
    messages[section][key]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v.as_str().map(|s| s.to_lowercase()))
        .collect()
}

fn estrai_correzione_nome(testo: &str, prefissi: &[String]) -> Option<String> {
    let testo_lower = testo.to_lowercase();
    let fine_prefisso = prefissi
        .iter()
        .filter_map(|p| testo_lower.rfind(p.as_str()).map(|pos| pos + p.len()))
        .max()?;
    let resto = testo_lower[fine_prefisso..].trim();
    if resto.is_empty() {
        return None;
    }
    Some(resto.split_whitespace().next().unwrap_or(resto).to_string())
}

fn capitalizza(testo: &str) -> String {
    let mut c = testo.chars();
    match c.next() {
        Some(prima) => prima.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn contiene(cmd: &str, parole: &[String]) -> bool {
    parole.iter().any(|p| cmd.contains(p.as_str()))
}

fn rimuovi_wakeword(cmd: &str, wakeword: &str) -> String {
    if cmd.contains(wakeword) {
        return cmd.replace(wakeword, "").trim().to_string();
    }
    let parole: Vec<&str> = cmd.split_whitespace().collect();
    if let Some(pos) = parole
        .iter()
        .position(|w| jaro_winkler(w, wakeword) > FUZZY_THRESHOLD)
    {
        return parole
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != pos)
            .map(|(_, w)| *w)
            .collect::<Vec<&str>>()
            .join(" ")
            .trim()
            .to_string();
    }
    cmd.trim().to_string()
}

fn estrai_nome(risposta: &str, prefissi: &[String]) -> String {
    let testo = risposta.to_lowercase();
    for p in prefissi {
        if let Some(resto) = testo.strip_prefix(p.as_str()) {
            let resto = resto.trim();
            if !resto.is_empty() {
                return resto.split_whitespace().next().unwrap_or(resto).to_string();
            }
        }
    }
    testo
        .split_whitespace()
        .next()
        .unwrap_or(&testo)
        .to_string()
}

const FUZZY_THRESHOLD: f64 = 0.85;

/// Azioni che un alias appreso può eseguire. Solo azioni SENZA parametri e
/// non distruttive: un alias associa una frase a una sola azione, quindi non
/// può portarsi dietro la query ("mettimi la musica di X") e non deve mai
/// poter spegnere o riavviare il PC senza la conferma vocale.
pub const AZIONI_ALIAS_SICURE: &[&str] = &[
    "open_music_player",
    "pause_music",
    "resume_music",
    "stop_music",
    "next_track",
    "previous_track",
];

// ─── Correzioni fonetiche ────────────────────────────────────────────────────

fn adatta_lingua(cmd: &str, messages: &Value) -> String {
    let mut result = cmd.to_string();

    // 1. Correzioni fonetiche hardcoded (rimangono, sono specifiche del
    //    parlato italiano e non cambiano con la lingua)
    let correzioni = [
        (r"\bmito\b", "mitology"),
        (r"\bmitolo\b", "mitology"),
        (r"\bcrita\b", "krita"),
        (r"\bcreta\b", "krita"),
        (r"\bconsole\b", "konsole"),
        (r"\bcaffeine\b", "kaffeine"),
        (r"\bcate\b", "kate"),
        (r"\bspegne\b", "spegni"),
        (r"\bspenge\b", "spegni"),
        (r"\bspinge\b", "spegni"),
        (r"\bspingi\b", "spegni"),
        (r"\bdolfin\b", "dolphin"),
        (r"\bmettimi\b", "metti"),
        (r"\bmettimela\b", "metti la"),
    ];
    for (pattern, replacement) in &correzioni {
        if let Ok(re) = Regex::new(pattern) {
            result = re.replace_all(&result, *replacement).into_owned();
        }
    }

    // 2. Sostituzione degli enclitici (mettimi → metti, aprimi → apri, ecc.)
    //    Ordinati per lunghezza decrescente, così "fammi sentire" viene
    //    sostituito prima di "fammi".
    if let Some(enclitici) = messages["enclitici"].as_object() {
        let mut coppie: Vec<(&String, &str)> = enclitici
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k, s)))
            .collect();
        // Ordina per lunghezza decrescente della chiave
       coppie.sort_by_key(|b| std::cmp::Reverse(b.0.len()));

        for (enclitico, base) in coppie {
            let pattern = format!(r"\b{}\b", regex::escape(enclitico));
            if let Ok(re) = Regex::new(&pattern) {
                result = re.replace_all(&result, base).into_owned();
            }
        }
    }

    result
}

#[allow(dead_code)]
fn estrai_url(testo: &str) -> Option<String> {
    Regex::new(r"https?://[^\s]+")
        .unwrap()
        .find(testo)
        .map(|m| m.as_str().to_string())
}

fn normalizza_percorso_vocale(testo: &str) -> String {
    let testo = testo.replace("trattino basso", "underscore");
    testo
        .split_whitespace()
        .map(|parola| match parola {
            "slash" | "barra" => "/",
            "punto" => ".",
            "trattino" => "-",
            "underscore" => "_",
            altro => altro,
        })
        .collect::<String>()
}

fn estrai_dopo(cmd: &str, parole: &[String]) -> Option<String> {
    let mut fine_migliore: Option<usize> = None;
    for p in parole {
        if p.is_empty() {
            continue;
        }
        if let Some(pos) = cmd.rfind(p.as_str()) {
            let fine = pos + p.len();
            if fine_migliore.is_none_or(|m| fine > m) {
                fine_migliore = Some(fine);
            }
        }
    }
    fine_migliore
        .map(|pos| cmd[pos..].trim().to_string())
        .filter(|s| !s.is_empty())
}

fn estrai_nome_e_luogo(testo: &str) -> Option<(String, String)> {
    for sep in [" in ", " dentro "] {
        if let Some(pos) = testo.find(sep) {
            let nome = testo[..pos].trim().to_string();
            let luogo = testo[pos + sep.len()..].trim().to_lowercase();
            if !nome.is_empty() && !luogo.is_empty() {
                return Some((nome, luogo));
            }
        }
    }
    None
}

fn estrai_sorgente_destinazione(cmd: &str, cmd_move: &[String]) -> Option<(String, String)> {
    let mut testo = cmd.to_string();
    for p in cmd_move {
        if let Some(pos) = testo.find(p.as_str()) {
            testo.replace_range(pos..pos + p.len(), "");
            break;
        }
    }
    let testo = testo.trim();
    for sep in [" in ", " dentro ", " verso "] {
        if let Some(pos) = testo.find(sep) {
            let sorgente = testo[..pos].trim().to_string();
            let destinazione = testo[pos + sep.len()..].trim().to_string();
            if !sorgente.is_empty() && !destinazione.is_empty() {
                return Some((sorgente, destinazione));
            }
        }
    }
    None
}

// ─── Gestione finestre ───────────────────────────────────────────────────────

fn apri_finestra_dedicata(browser: &str, url: &str) {
    let flag = if browser.to_lowercase().contains("firefox") {
        "-new-window"
    } else {
        "--new-window"
    };
    let lanciato = std::process::Command::new(browser)
        .arg(flag)
        .arg(url)
        .spawn()
        .is_ok();
    if !lanciato {
        let _ = webbrowser::open(url);
    }
}

fn apri_finestra_dedicata_tracciata(browser: &str, url: &str) -> Option<String> {
    let prima = elenco_finestre_kdotool();
    apri_finestra_dedicata(browser, url);
    for _ in 0..15 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let dopo = elenco_finestre_kdotool();
        if let Some(nuova) = dopo.iter().find(|id| !prima.contains(id)) {
            return Some(nuova.clone());
        }
    }
    None
}

fn elenco_finestre_kdotool() -> Vec<String> {
    std::process::Command::new("kdotool")
        .arg("search")
        .arg("--name")
        .arg(".")
        .output()
        .ok()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn chiudi_finestra_id(id: &str) -> bool {
    std::process::Command::new("kdotool")
        .arg("windowclose")
        .arg(id)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn termina_processo(nome: &str) -> bool {
    match std::process::Command::new("pkill")
        .arg("-x")
        .arg(nome)
        .status()
    {
        Ok(status) => status.success(),
        Err(e) => {
            eprintln!("Errore chiusura {nome}: {e}");
            false
        }
    }
}

fn chiudi_finestra_titolo(titolo: &str) -> bool {
    let titolo = titolo.to_lowercase();
    let via_wmctrl = std::process::Command::new("wmctrl")
        .arg("-c")
        .arg(&titolo)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if via_wmctrl {
        return true;
    }
    std::process::Command::new("kdotool")
        .arg("search")
        .arg("--name")
        .arg(&titolo)
        .output()
        .ok()
        .and_then(|o| {
            let ids = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if ids.is_empty() {
                return None;
            }
            let mut chiuse = false;
            for id in ids.lines() {
                let ok = std::process::Command::new("kdotool")
                    .arg("windowclose")
                    .arg(id)
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                chiuse = chiuse || ok;
            }
            Some(chiuse)
        })
        .unwrap_or(false)
}

// ─── Ricerca file ────────────────────────────────────────────────────────────

fn cartella_esclusa(nome: &str) -> bool {
    matches!(
        nome,
        "proc" | "sys" | "dev" | "run" | "snap" | "lost+found" | "node_modules" | ".git" | ".cache"
    )
}

fn radici_filesystem() -> Vec<PathBuf> {
    let mut radici = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        radici.push(PathBuf::from(home));
    }
    radici.push(PathBuf::from("/"));
    radici
}

fn cerca_file_indicizzata(query: &str) -> Option<Vec<PathBuf>> {
    for tool in ["plocate", "locate"] {
        if let Ok(out) = std::process::Command::new(tool)
            .arg("-i")
            .arg(query)
            .output()
        {
            if out.status.success() {
                let risultati: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .map(PathBuf::from)
                    .collect();
                if !risultati.is_empty() {
                    return Some(risultati);
                }
            }
        }
    }
    None
}

fn cerca_file_manuale(
    query: &str,
    max_risultati: usize,
    timeout: std::time::Duration,
) -> Vec<PathBuf> {
    use std::time::Instant;
    let query_lower = query.to_lowercase();
    let inizio = Instant::now();
    let mut risultati = Vec::new();
    'radici: for radice in radici_filesystem() {
        let mut stack = vec![radice];
        while let Some(dir) = stack.pop() {
            if inizio.elapsed() > timeout || risultati.len() >= max_risultati {
                break 'radici;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let percorso = entry.path();
                let nome = entry.file_name().to_string_lossy().to_string();
                if nome.starts_with('.') {
                    continue;
                }
                if percorso.is_dir() {
                    if cartella_esclusa(&nome) {
                        continue;
                    }
                    stack.push(percorso.clone());
                }
                if nome.to_lowercase().contains(&query_lower) {
                    risultati.push(percorso);
                    if risultati.len() >= max_risultati {
                        break 'radici;
                    }
                }
            }
        }
    }
    risultati
}

fn cerca_file_sistema(query: &str, messages: &Value) -> Vec<PathBuf> {
    const MAX_RISULTATI: usize = 30;
    const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
    const MEMORIA_MAX_AGE: u64 = 7 * 24 * 3600;

    if let Some(risultati) = memory::lookup_files(query, MEMORIA_MAX_AGE) {
        println!(
            "💾 {}",
            msg_other(
                messages,
                "memory_reuse_file",
                &[("{n}", &risultati.len().to_string()), ("{query}", query)]
            )
        );
        return risultati.into_iter().take(MAX_RISULTATI).collect();
    }
    let risultati = if let Some(r) = cerca_file_indicizzata(query) {
        if !r.is_empty() {
            r.into_iter().take(MAX_RISULTATI).collect()
        } else {
            cerca_file_manuale(query, MAX_RISULTATI, TIMEOUT)
        }
    } else {
        cerca_file_manuale(query, MAX_RISULTATI, TIMEOUT)
    };

    if !risultati.is_empty() {
        if let Err(e) = memory::store_files(query, &risultati) {
            eprintln!(
                "⚠️  {}",
                msg_other(
                    messages,
                    "memory_save_file_error",
                    &[("{query}", query), ("{error}", &e.to_string())]
                )
            );
        }
    }
    risultati
}

const ESTENSIONI_AUDIO: &[&str] = &[
    "mp3", "flac", "ogg", "oga", "wav", "m4a", "aac", "opus", "wma",
];

fn elenca_file_audio_ricorsivi(dir: &std::path::Path, max: usize) -> Vec<PathBuf> {
    let mut trovati = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(corrente) = stack.pop() {
        if trovati.len() >= max {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&corrente) else {
            continue;
        };
        for entry in entries.flatten() {
            let percorso = entry.path();
            if percorso.is_dir() {
                stack.push(percorso);
            } else if percorso
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| ESTENSIONI_AUDIO.contains(&e.to_lowercase().as_str()))
                .unwrap_or(false)
            {
                trovati.push(percorso);
            }
        }
    }
    trovati.sort();
    trovati.truncate(max);
    trovati
}

// ─── Musica: ricerca con radici apprese e cache ─────────────────────────────

fn normalizza_nome(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn radici_musica() -> Vec<PathBuf> {
    const FS_DATI: &[&str] = &[
        "ext2", "ext3", "ext4", "btrfs", "xfs", "f2fs", "ntfs", "ntfs3", "fuseblk", "exfat",
        "vfat", "zfs", "reiserfs", "jfs",
    ];
    const PREFISSI_ESCLUSI: &[&str] = &[
        "/boot",
        "/snap",
        "/var",
        "/tmp",
        "/sys",
        "/proc",
        "/dev",
        "/run/user",
        "/usr",
        "/opt",
        "/etc",
    ];
    let mut radici: Vec<PathBuf> = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        radici.push(PathBuf::from(home));
    }
    match std::fs::read_to_string("/proc/mounts") {
        Ok(mounts) => {
            for riga in mounts.lines() {
                let campi: Vec<&str> = riga.split_whitespace().collect();
                if campi.len() < 3 {
                    continue;
                }
                let mountpoint = campi[1].replace("\\040", " ");
                let fstype = campi[2];
                if mountpoint == "/" || !FS_DATI.contains(&fstype) {
                    continue;
                }
                if PREFISSI_ESCLUSI.iter().any(|p| mountpoint.starts_with(p)) {
                    continue;
                }
                radici.push(PathBuf::from(mountpoint));
            }
        }
        Err(_) => {
            for r in radici_filesystem() {
                if !radici.contains(&r) {
                    radici.push(r);
                }
            }
        }
    }
    radici.sort();
    radici.dedup();
    let tutte = radici.clone();
    radici.retain(|r| !tutte.iter().any(|altra| altra != r && r.starts_with(altra)));
    radici
}

fn e_file_audio(p: &std::path::Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| ESTENSIONI_AUDIO.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

fn radice_comune(percorsi: &[PathBuf]) -> Option<PathBuf> {
    let primo = percorsi.first()?.parent()?.to_path_buf();
    let mut comune = primo;
    for p in &percorsi[1..] {
        while !p.starts_with(&comune) {
            comune = comune.parent()?.to_path_buf();
        }
    }
    if comune == *"/" {
        return None;
    }
    Some(comune)
}

fn cerca_musica_indicizzata(query: &str, max: usize) -> Option<Vec<PathBuf>> {
    let parole: Vec<&str> = query.split_whitespace().collect();
    if parole.is_empty() {
        return None;
    }
    let pattern = if parole.len() > 1 {
        format!("*{}*", parole.join("*"))
    } else {
        parole[0].to_string()
    };
    for tool in ["plocate", "locate"] {
        let Ok(out) = std::process::Command::new(tool)
            .args(["-i", "-l", "50000"])
            .arg(&pattern)
            .output()
        else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let mut visti = std::collections::HashSet::new();
        let mut brani: Vec<PathBuf> = Vec::new();
        for riga in String::from_utf8_lossy(&out.stdout).lines() {
            if brani.len() >= max {
                break;
            }
            let p = PathBuf::from(riga);
            if p.is_dir() {
                for b in elenca_file_audio_ricorsivi(&p, max) {
                    if brani.len() >= max {
                        break;
                    }
                    if visti.insert(b.clone()) {
                        brani.push(b);
                    }
                }
            } else if e_file_audio(&p) && p.is_file() && visti.insert(p.clone()) {
                brani.push(p);
            }
        }
        if !brani.is_empty() {
            brani.sort();
            return Some(brani);
        }
    }
    None
}

fn cerca_musica_manuale(query: &str, max: usize, timeout: std::time::Duration) -> Vec<PathBuf> {
    let q = normalizza_nome(query);
    if q.is_empty() {
        return Vec::new();
    }
    let inizio = std::time::Instant::now();
    let mut visti = std::collections::HashSet::new();
    let mut brani: Vec<PathBuf> = Vec::new();
    'radici: for radice in radici_musica() {
        let mut stack = vec![radice];
        while let Some(dir) = stack.pop() {
            if inizio.elapsed() > timeout || brani.len() >= max {
                break 'radici;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let percorso = entry.path();
                let nome = entry.file_name().to_string_lossy().to_string();
                if nome.starts_with('.') {
                    continue;
                }
                let e_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                if e_dir {
                    if cartella_esclusa(&nome) {
                        continue;
                    }
                    if normalizza_nome(&nome).contains(&q) {
                        for b in elenca_file_audio_ricorsivi(&percorso, max) {
                            if brani.len() >= max {
                                break;
                            }
                            if visti.insert(b.clone()) {
                                brani.push(b);
                            }
                        }
                    } else {
                        stack.push(percorso);
                    }
                } else if e_file_audio(&percorso)
                    && normalizza_nome(&percorso.to_string_lossy()).contains(&q)
                    && visti.insert(percorso.clone())
                {
                    brani.push(percorso);
                    if brani.len() >= max {
                        break 'radici;
                    }
                }
            }
        }
    }
    brani.sort();
    brani
}

fn cerca_musica_nelle_radici(query: &str, radici: &[PathBuf], max: usize) -> Vec<PathBuf> {
    let q = normalizza_nome(query);
    if q.is_empty() {
        return Vec::new();
    }
    let mut visti = std::collections::HashSet::new();
    let mut brani: Vec<PathBuf> = Vec::new();
    'radici: for radice in radici {
        let mut stack = vec![radice.clone()];
        while let Some(dir) = stack.pop() {
            if brani.len() >= max {
                break 'radici;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let percorso = entry.path();
                let nome = entry.file_name().to_string_lossy().to_string();
                if nome.starts_with('.') {
                    continue;
                }
                let e_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                if e_dir {
                    if cartella_esclusa(&nome) {
                        continue;
                    }
                    if normalizza_nome(&nome).contains(&q) {
                        for b in elenca_file_audio_ricorsivi(&percorso, max) {
                            if brani.len() >= max {
                                break;
                            }
                            if visti.insert(b.clone()) {
                                brani.push(b);
                            }
                        }
                    } else {
                        stack.push(percorso);
                    }
                } else if e_file_audio(&percorso)
                    && normalizza_nome(&percorso.to_string_lossy()).contains(&q)
                    && visti.insert(percorso.clone())
                {
                    brani.push(percorso);
                    if brani.len() >= max {
                        break 'radici;
                    }
                }
            }
        }
    }
    brani.sort();
    brani
}

fn cerca_musica_tutti_dischi(query: &str, max: usize, messages: &Value) -> Vec<PathBuf> {
    const MEMORIA_MAX_AGE: u64 = 7 * 24 * 3600;

    if let Some(brani) = memory::lookup_musica(query, MEMORIA_MAX_AGE) {
        println!(
            "💾 {}",
            msg_other(
                messages,
                "memory_reuse_music",
                &[("{n}", &brani.len().to_string()), ("{query}", query)]
            )
        );
        return brani.into_iter().take(max).collect();
    }

    if let Some(radici) = memory::music_roots() {
        let brani = cerca_musica_nelle_radici(query, &radici, max);
        if !brani.is_empty() {
            println!(
                "💾 {}",
                msg_other(
                    messages,
                    "memory_search_roots",
                    &[
                        ("{n}", &radici.len().to_string()),
                        ("{results}", &brani.len().to_string())
                    ]
                )
            );
            if let Err(e) = memory::store_musica(query, &brani) {
                eprintln!(
                    "⚠️ {}",
                    msg_other(
                        messages,
                        "memory_save_music_error",
                        &[("{query}", query), ("{error}", &e.to_string())]
                    )
                );
            }
            return brani;
        }
    }

    let brani = if let Some(b) = cerca_musica_indicizzata(query, max) {
        b
    } else {
        cerca_musica_manuale(query, max, std::time::Duration::from_secs(30))
    };
    if !brani.is_empty() {
        if let Some(radice) = radice_comune(&brani) {
            if let Err(e) = memory::store_music_root(&radice) {
                eprintln!(
                    "⚠️  {}",
                    msg_other(
                        messages,
                        "music_root_save_error",
                        &[("{error}", &e.to_string())]
                    )
                );
            } else {
                println!(
                    "💾 {}",
                    msg_other(
                        messages,
                        "music_root_learned",
                        &[("{path}", &radice.display().to_string())]
                    )
                );
            }
        }
        if let Err(e) = memory::store_musica(query, &brani) {
            eprintln!(
                "⚠️ {}",
                msg_other(
                    messages,
                    "memory_save_music_error",
                    &[("{query}", query), ("{error}", &e.to_string())]
                )
            );
        }
    }

    brani
}

fn processo_attivo(nome: &str) -> bool {
    std::process::Command::new("pgrep")
        .args(["-x", nome])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

// ─── Strategia playlist ──────────────────────────────────────────────────────

struct StrategiaPlaylist {
    arg_accoda: Vec<String>,
    arg_sostituisci: Vec<String>,
    arg_avvia: Vec<String>,
    supportata: bool,
}

fn s_vec(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn leggi_help_player(binario: &str) -> Option<String> {
    let mut child = Command::new(binario)
        .arg("--help")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .spawn()
        .ok()?;
    let inizio = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if inizio.elapsed() > Duration::from_millis(800) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    }
    let out = child.wait_with_output().ok()?;
    let mut testo = String::from_utf8_lossy(&out.stdout).to_string();
    testo.push_str(&String::from_utf8_lossy(&out.stderr));
    if testo.is_empty() {
        None
    } else {
        Some(testo)
    }
}

fn strategia_da_help(nome_player: &str, binario: &str) -> Option<StrategiaPlaylist> {
    let help = leggi_help_player(binario)?;
    let help_lower = help.to_lowercase();
    const CANDIDATI_ACCODA: &[(&str, &[&str])] = &[
        ("--enqueue", &["--enqueue"]),
        ("--append", &["--append"]),
        (
            "--playlist-enqueue",
            &["--one-instance", "--playlist-enqueue"],
        ),
        ("--queue", &["--queue"]),
        ("--add-to-playlist", &["--add-to-playlist"]),
        ("-e, --enqueue", &["--enqueue"]),
        (" -e ", &["-e"]),
    ];
    const CANDIDATI_SOSTITUISCI: &[(&str, &[&str])] = &[
        ("--load", &["--load"]),
        ("--replace", &["--replace"]),
        ("--playlist-clear", &["--playlist-clear"]),
    ];
    const CANDIDATI_AVVIA: &[(&str, &[&str])] =
        &[("--play", &["--play"]), ("--start", &["--start"])];
    let _ = nome_player;
    let arg_accoda: Vec<String> = CANDIDATI_ACCODA
        .iter()
        .find(|(flag, _)| help_lower.contains(flag))
        .map(|(_, args)| args.iter().map(|s| s.to_string()).collect())?;
    let arg_sostituisci: Vec<String> = CANDIDATI_SOSTITUISCI
        .iter()
        .find(|(flag, _)| help_lower.contains(flag))
        .map(|(_, args)| args.iter().map(|s| s.to_string()).collect())
        .unwrap_or_default();
    let arg_avvia: Vec<String> = CANDIDATI_AVVIA
        .iter()
        .find(|(flag, _)| help_lower.contains(flag))
        .map(|(_, args)| args.iter().map(|s| s.to_string()).collect())
        .unwrap_or_default();
    Some(StrategiaPlaylist {
        arg_accoda,
        arg_sostituisci,
        arg_avvia,
        supportata: true,
    })
}

fn strategia_playlist(nome_player: &str) -> StrategiaPlaylist {
    if let Ok(arg) = std::env::var("ASSISTENTE_PLAYER_APPEND_ARG") {
        let arg_accoda: Vec<String> = arg.split_whitespace().map(String::from).collect();
        if !arg_accoda.is_empty() {
            let arg_avvia = std::env::var("ASSISTENTE_PLAYER_PLAY_ARG")
                .map(|a| a.split_whitespace().map(String::from).collect())
                .unwrap_or_default();
            let arg_sostituisci = std::env::var("ASSISTENTE_PLAYER_REPLACE_ARG")
                .map(|a| a.split_whitespace().map(String::from).collect())
                .unwrap_or_else(|_| arg_accoda.clone());
            return StrategiaPlaylist {
                arg_accoda,
                arg_sostituisci,
                arg_avvia,
                supportata: true,
            };
        }
    }
    let hardcoded = match nome_player {
        "strawberry" | "clementine" | "amarok" => Some(StrategiaPlaylist {
            arg_accoda: s_vec(&["--append"]),
            arg_sostituisci: s_vec(&["--load"]),
            arg_avvia: s_vec(&["--play"]),
            supportata: true,
        }),
        "audacious" | "qmmp" => Some(StrategiaPlaylist {
            arg_accoda: s_vec(&["--enqueue"]),
            arg_sostituisci: s_vec(&["--enqueue"]),
            arg_avvia: s_vec(&["--play"]),
            supportata: true,
        }),
        "vlc" | "cvlc" => Some(StrategiaPlaylist {
            arg_accoda: s_vec(&["--one-instance", "--playlist-enqueue"]),
            arg_sostituisci: s_vec(&["--one-instance", "--playlist-clear"]),
            arg_avvia: Vec::new(),
            supportata: true,
        }),
        _ => None,
    };
    if let Some(s) = hardcoded {
        return s;
    }
    if let Some(s) = strategia_da_help(nome_player, nome_player) {
        println!(
            "🔎 Player '{}' sconosciuto: dedotto da --help → accoda con {:?}, sostituisci con {:?}",
            nome_player, s.arg_accoda, s.arg_sostituisci
        );
        return s;
    }
    StrategiaPlaylist {
        arg_accoda: Vec::new(),
        arg_sostituisci: Vec::new(),
        arg_avvia: Vec::new(),
        supportata: false,
    }
}

// ─── Azioni musicali riutilizzabili ─────────────────────────────────────────

fn azione_play_files(query: &str, messages: &Value) -> Result<usize, anyhow::Error> {
    let brani = cerca_musica_tutti_dischi(query, 1000, messages);
    if brani.is_empty() {
        return Ok(0);
    }

    let cfg = crate::config::load_config()?;
    if cfg.musicplayer.is_empty() {
        return Ok(0);
    }
    let nome_player = std::path::Path::new(&cfg.musicplayer)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();

    // Se il player è già attivo, usa playerctl open (sostituisce la
    // playlist senza chiudere il player, evitando il reload della
    // sessione salvata).
    if processo_attivo(&nome_player) {
        println!(
            "🎵 Sostituisco playlist via playerctl ({} brani)",
            brani.len()
        );
        let mut cmd = std::process::Command::new("playerctl");
        cmd.args(["--player", &nome_player, "open"]);
        for brano in &brani {
            cmd.arg(brano);
        }
        let ok = cmd.status().map(|s| s.success()).unwrap_or(false);

        if ok {
            // Avvia la riproduzione
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = std::process::Command::new("playerctl")
                .args(["--player", &nome_player, "play"])
                .status();
            return Ok(brani.len());
        }

        // Fallback: chiudi e riapri (per player che non supportano open)
        println!("⚠️ playerctl open fallito, provo chiudendo e riaprendo");
        termina_processo(&nome_player);
        std::thread::sleep(std::time::Duration::from_millis(500));
    }

    let strategia = strategia_playlist(&nome_player);
    if !strategia.supportata {
        eprintln!(
            "⚠️ {}",
            msg_other(messages, "player_unknown", &[("{player}", &nome_player)])
        );
    }

    let mut cmd = std::process::Command::new(&cfg.musicplayer);
    cmd.args(&strategia.arg_sostituisci)
        .args(&brani)
        .args(&strategia.arg_avvia);
    cmd.spawn()?;

    std::thread::sleep(std::time::Duration::from_millis(800));
    let _ = std::process::Command::new("playerctl")
        .args(["--player", &nome_player, "play"])
        .status();

    Ok(brani.len())
}

fn azione_add_to_playlist(query: &str, messages: &Value) -> Result<usize, anyhow::Error> {
    let brani = cerca_musica_tutti_dischi(query, 1000, messages);
    if brani.is_empty() {
        return Ok(0);
    }
    let cfg = crate::config::load_config()?;
    if cfg.musicplayer.is_empty() {
        return Ok(0);
    }
    let nome_player = std::path::Path::new(&cfg.musicplayer)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let strategia = strategia_playlist(&nome_player);
    if !strategia.supportata {
        eprintln!(
            "⚠️ {}",
            msg_other(messages, "player_unknown", &[("{player}", &nome_player)])
        );
    }
    let mut cmd = std::process::Command::new(&cfg.musicplayer);
    cmd.args(&strategia.arg_accoda).args(&brani);
    cmd.spawn()?;
    Ok(brani.len())
}

fn azione_svuota_playlist(messages: &Value) -> Result<bool, anyhow::Error> {
    let cfg = crate::config::load_config()?;
    let nome_player = std::path::Path::new(&cfg.musicplayer)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let ok = std::process::Command::new("playerctl")
        .args(["--player", &nome_player, "stop"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        tts::speak(&msg_other(messages, "playlist_cleared", &[]))?;
        Ok(true)
    } else {
        tts::speak(&msg_other(messages, "playlist_clear_failed", &[]))?;
        Ok(false)
    }
}

fn azione_pausa_musica(messages: &Value) -> Result<bool, anyhow::Error> {
    let cfg = crate::config::load_config()?;
    let nome_player = std::path::Path::new(&cfg.musicplayer)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let ok = std::process::Command::new("pkill")
        .args(["-STOP", "-f", &nome_player])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        tts::speak(&msg_other(messages, "music_paused", &[]))?;
    } else {
        tts::speak(&msg_other(messages, "music_not_playing", &[]))?;
    }
    Ok(ok)
}

fn azione_riprendi_musica(messages: &Value) -> Result<bool, anyhow::Error> {
    let cfg = crate::config::load_config()?;
    let nome_player = std::path::Path::new(&cfg.musicplayer)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let ok = std::process::Command::new("pkill")
        .args(["-CONT", "-f", &nome_player])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        tts::speak(&msg_other(messages, "music_resumed", &[]))?;
    } else {
        tts::speak(&msg_other(messages, "music_not_paused", &[]))?;
    }
    Ok(ok)
}

fn azione_ferma_musica(messages: &Value) -> Result<bool, anyhow::Error> {
    let cfg = crate::config::load_config()?;
    termina_processo(&cfg.musicplayer);
    tts::speak(&msg_other(messages, "music_player_closed", &[]))?;
    Ok(true)
}

fn azione_apri_music_player(messages: &Value) -> Result<bool, anyhow::Error> {
    let cfg = crate::config::load_config()?;
    if cfg.musicplayer.is_empty() {
        return Ok(false);
    }
    let nome_player = std::path::Path::new(&cfg.musicplayer)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    if processo_attivo(&nome_player) {
        let _ = std::process::Command::new("playerctl")
            .args(["--player", &nome_player, "play"])
            .status();
        let _ = std::process::Command::new("pkill")
            .args(["-CONT", "-f", &nome_player])
            .status();
        let msg = msg_other(messages, "music_started", &[]);
        if !msg.is_empty() {
            tts::speak(&msg)?;
        }
        return Ok(true);
    }
    let strategia = strategia_playlist(&nome_player);
    let mut cmd = std::process::Command::new(&cfg.musicplayer);
    cmd.args(&strategia.arg_avvia);
    cmd.spawn()?;
    let msg = msg_other(
        messages,
        "music_player_opened",
        &[("{musicprog}", &cfg.musicplayer)],
    );
    if !msg.is_empty() {
        tts::speak(&msg)?;
    }
    Ok(true)
}

fn azione_prossima_traccia(messages: &Value) -> Result<bool, anyhow::Error> {
    let cfg = crate::config::load_config()?;
    let nome_player = std::path::Path::new(&cfg.musicplayer)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();

    println!("🎵 Provo: playerctl --player={} next", nome_player);
    let ok1 = std::process::Command::new("playerctl")
        .args(["--player", &nome_player, "next"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    let ok = if ok1 {
        true
    } else {
        println!("🎵 Provo: playerctl next (senza --player)");
        std::process::Command::new("playerctl")
            .args(["next"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };

    if ok {
        let msg = msg_other(messages, "next_track_played", &[]);
        if !msg.is_empty() {
            tts::speak(&msg)?;
        }
    } else {
        eprintln!("❌ playerctl next FALLITO");
        tts::speak("Non riesco a passare alla prossima traccia.")?;
    }
    Ok(ok)
}

fn azione_traccia_precedente(messages: &Value) -> Result<bool, anyhow::Error> {
    let cfg = crate::config::load_config()?;
    let nome_player = std::path::Path::new(&cfg.musicplayer)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();

    println!("🎵 Provo: playerctl --player={} previous", nome_player);
    let ok1 = std::process::Command::new("playerctl")
        .args(["--player", &nome_player, "previous"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    let ok = if ok1 {
        true
    } else {
        println!("🎵 Provo: playerctl previous (senza --player)");
        std::process::Command::new("playerctl")
            .args(["previous"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };

    if ok {
        let msg = msg_other(messages, "previous_track_played", &[]);
        if !msg.is_empty() {
            tts::speak(&msg)?;
        }
    } else {
        eprintln!("❌ playerctl previous FALLITO");
        tts::speak("Non riesco a tornare alla traccia precedente.")?;
    }
    Ok(ok)
}

fn azione_set_volume(level: u8, messages: &Value) -> Result<bool, anyhow::Error> {
    let _ = std::process::Command::new("pactl")
        .args(["set-sink-volume", "@DEFAULT_SINK@", &format!("{}%", level)])
        .status();
    tts::speak(&msg_other(
        messages,
        "volume_set",
        &[("{percent}", &level.to_string())],
    ))?;
    Ok(true)
}

fn azione_mute_volume(messages: &Value) -> Result<bool, anyhow::Error> {
    let _ = std::process::Command::new("pactl")
        .args(["set-sink-mute", "@DEFAULT_SINK@", "1"])
        .status();
    tts::speak(&msg_other(messages, "volume_muted", &[]))?;
    Ok(true)
}

fn azione_unmute_volume(messages: &Value) -> Result<bool, anyhow::Error> {
    let _ = std::process::Command::new("pactl")
        .args(["set-sink-mute", "@DEFAULT_SINK@", "0"])
        .status();
    let msg = msg_other(messages, "volume_unmuted", &[]);
    if !msg.is_empty() {
        tts::speak(&msg)?;
    }
    Ok(true)
}

fn azione_stop_radio(messages: &Value) -> Result<bool, anyhow::Error> {
    radio::stop_radio();
    tts::speak(&msg_other(messages, "radio_closed", &[]))?;
    Ok(true)
}

fn azione_close_browser(messages: &Value) -> Result<bool, anyhow::Error> {
    let cfg = crate::config::load_config()?;
    termina_processo(&cfg.browser);
    tts::speak(&msg_other(messages, "browser_closed", &[]))?;
    Ok(true)
}

fn azione_close_music_player(messages: &Value) -> Result<bool, anyhow::Error> {
    let cfg = crate::config::load_config()?;
    termina_processo(&cfg.musicplayer);
    tts::speak(&msg_other(messages, "music_player_closed", &[]))?;
    Ok(true)
}

fn costruisci_contesto() -> String {
    let cfg = match crate::config::load_config() {
        Ok(c) => c,
        Err(_) => return "Configurazione non disponibile.".to_string(),
    };
    let nome_player = std::path::Path::new(&cfg.musicplayer)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let player_attivo = processo_attivo(&nome_player);
    let radici_str = match memory::music_roots() {
        Some(r) => r
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", "),
        None => "(nessuna radice musicale appresa finora)".to_string(),
    };
    format!(
        "Browser configurato: {}\nMusic player configurato: {}\nPlayer attivo: {}\nRadici musicali note: {}",
        cfg.browser, cfg.musicplayer,
        if player_attivo { "sì" } else { "no" },
        radici_str,
    )
}

// ─── Ricerca programmi per l'AI ──────────────────────────────────────────────

fn lista_programmi_per_ai(path: &std::path::Path, max: usize) -> String {
    use std::collections::HashSet;
    use std::fs::File;
    use std::io::{BufRead, BufReader};
    let file = match File::open(path) {
        Ok(f) => f,
        Err(_) => return String::new(),
    };
    let mut visti = HashSet::new();
    let mut voci = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let line = line.trim().to_string();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((nome, eseguibile)) = line.split_once('=') else {
            continue;
        };
        let nome = nome.trim();
        let eseguibile = eseguibile.trim();
        let bin = eseguibile.split_whitespace().next().unwrap_or("");
        if bin.is_empty() || bin.contains('/') {
            continue;
        }
        if !visti.insert(bin.to_string()) {
            continue;
        }
        voci.push(format!("{} ({})", nome, bin));
        if voci.len() >= max {
            break;
        }
    }
    voci.join(", ")
}

// ─── AI Action Agent ─────────────────────────────────────────────────────────

fn esegui_azione_ai(action: &Value, messages: &Value) -> Result<bool, anyhow::Error> {
    let tipo = action["action"].as_str().unwrap_or("");
    match tipo {
        "open_program" => {
            let programma = action["program"].as_str().unwrap_or("").trim();
            if programma.is_empty() || programma.contains('/') || programma.contains(' ') {
                return Ok(false);
            }
            std::process::Command::new(programma).spawn()?;
            Ok(true)
        }
        "close_program" => {
            let programma = action["program"].as_str().unwrap_or("").trim();
            if programma.is_empty() {
                return Ok(false);
            }
            termina_processo(programma);
            Ok(true)
        }
        "open_url" => {
            let url = action["url"].as_str().unwrap_or("").trim();
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return Ok(false);
            }
            webbrowser::open(url).map_err(|e| anyhow::anyhow!(e.to_string()))?;
            Ok(true)
        }
        "close_browser" => azione_close_browser(messages),
        "close_music_player" => azione_close_music_player(messages),
        "play_files" => {
            let query = action["query"].as_str().unwrap_or("").trim();
            if query.is_empty() {
                return Ok(false);
            }
            Ok(azione_play_files(query, messages)? > 0)
        }
        "add_to_playlist" => {
            let query = action["query"].as_str().unwrap_or("").trim();
            if query.is_empty() {
                return Ok(false);
            }
            Ok(azione_add_to_playlist(query, messages)? > 0)
        }
        "clear_playlist" => azione_svuota_playlist(messages),
        "pause_music" => azione_pausa_musica(messages),
        "resume_music" => azione_riprendi_musica(messages),
        "stop_music" => azione_ferma_musica(messages),
        "open_music_player" => azione_apri_music_player(messages),
        "next_track" => azione_prossima_traccia(messages),
        "previous_track" => azione_traccia_precedente(messages),
        "play_track" => {
            let n = action["track"].as_u64().unwrap_or(0) as u32;
            if n == 0 {
                return Ok(false);
            }
            let cfg = crate::config::load_config()?;
            let nome_player = std::path::Path::new(&cfg.musicplayer)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            let ok = std::process::Command::new("playerctl")
                .args(["--player", &nome_player, "position", &n.to_string()])
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            Ok(ok)
        }
        "set_volume" => {
            let level = action["level"].as_u64().unwrap_or(50).min(100) as u8;
            azione_set_volume(level, messages)
        }
        "mute_volume" => azione_mute_volume(messages),
        "unmute_volume" => azione_unmute_volume(messages),
        "stop_radio" => azione_stop_radio(messages),
        "search_files" => {
            let query = action["query"].as_str().unwrap_or("").trim();
            if query.is_empty() {
                return Ok(false);
            }
            let risultati = cerca_file_sistema(query, messages);
            let audio: Vec<PathBuf> = risultati
                .iter()
                .filter(|p| e_file_audio(p) && p.is_file())
                .cloned()
                .collect();
            if !audio.is_empty() {
                return Ok(azione_play_files(query, messages)? > 0);
            }
            match risultati.first() {
                Some(primo) => {
                    let cartella = if primo.is_dir() {
                        primo.as_path()
                    } else {
                        primo.parent().unwrap_or(primo.as_path())
                    };
                    system::apri_gestore_file(cartella.to_string_lossy().as_ref());
                    Ok(true)
                }
                None => Ok(false),
            }
        }
        "type_text" => {
            let testo = action["text"].as_str().unwrap_or("");
            let status = std::process::Command::new("wtype").arg(testo).status()?;
            Ok(status.success())
        }
        "key" => {
            let key = action["key"].as_str().unwrap_or("").trim();
            if key.is_empty() {
                return Ok(false);
            }
            let status = std::process::Command::new("wtype")
                .args(["-k", key])
                .status()?;
            Ok(status.success())
        }
        "hotkey" => {
            let keys = match action["keys"].as_array() {
                Some(k) if !k.is_empty() => k,
                _ => return Ok(false),
            };
            let mut cmd = std::process::Command::new("wtype");
            let mut modifiers = Vec::new();
            let mut normal_key: Option<String> = None;
            for value in keys {
                let key = value.as_str().unwrap_or("").trim();
                match key.to_uppercase().as_str() {
                    "CTRL" | "CONTROL" => modifiers.push("ctrl"),
                    "ALT" => modifiers.push("alt"),
                    "SHIFT" => modifiers.push("shift"),
                    "SUPER" | "META" | "WIN" | "LOGO" => modifiers.push("logo"),
                    _ => {
                        if normal_key.is_some() {
                            return Ok(false);
                        }
                        normal_key = Some(key.to_string());
                    }
                }
            }
            let key = match normal_key {
                Some(k) if !k.is_empty() => k,
                _ => return Ok(false),
            };
            for modifier in &modifiers {
                cmd.args(["-M", modifier]);
            }
            cmd.args(["-k", &key]);
            for modifier in modifiers.iter().rev() {
                cmd.args(["-m", modifier]);
            }
            Ok(cmd.status()?.success())
        }
        "wait" => {
            let ms = action["ms"].as_u64().unwrap_or(0).min(10_000);
            std::thread::sleep(std::time::Duration::from_millis(ms));
            Ok(true)
        }
        // Spegni/riavvia non si eseguono mai direttamente da un piano AI:
        // `esegui` li intercetta prima e chiede la conferma vocale.
        "shutdown_pc" | "reboot_pc" => {
            println!(
                "⚠️ Azione '{}' ignorata: richiede conferma vocale",
                action["action"].as_str().unwrap_or("?")
            );
            Ok(false)
        }
        _ => Ok(false),
    }
}

fn esegui_piano_ai(piano: &Value, messages: &Value) -> Result<usize, anyhow::Error> {
    let actions = match piano["actions"].as_array() {
        Some(actions) if !actions.is_empty() => actions,
        _ => return Ok(0),
    };
    let mut eseguite = 0usize;
    for action in actions {
        match esegui_azione_ai(action, messages) {
            Ok(true) => eseguite += 1,
            Ok(false) => {
                let tipo = action["action"].as_str().unwrap_or("?");
                println!("⚠️ Azione '{}' senza risultati (ignorata)", tipo);
            }
            Err(e) => return Err(e),
        }
    }
    Ok(eseguite)
}

// ─── IntentHandler ───────────────────────────────────────────────────────────

pub struct IntentHandler {
    pub active: bool,
    pub wakeword: String,
    pub botname: String,
    pub messages: Value,
    pub listaprogrammi: PathBuf,
    pub listabookmarks: PathBuf,
    pub stations_csv: PathBuf,
    pub youtube_open: bool,
    pub awaiting_shutdown: bool,
    pub awaiting_reboot: bool,
    pub awaiting_delete: Option<String>,
    pub speaker_corrente: Option<String>,
    awaiting_enroll: bool,
    pending_enroll_audio: Option<Vec<f32>>,
    enroll_declined: bool,
    speaker_gia_salutati: std::collections::HashSet<String>,
    ultimo_campione_audio: Option<Vec<f32>>,
    pub tx_output: Sender<String>,
    finestre_bookmark: std::collections::HashMap<String, String>,
}

impl IntentHandler {
    pub fn new(
        wakeword: String,
        botname: String,
        messages: Value,
        listaprogrammi: PathBuf,
        listabookmarks: PathBuf,
        stations_csv: PathBuf,
        tx_output: Sender<String>,
    ) -> Self {
        Self {
            active: false,
            wakeword,
            botname,
            messages,
            listaprogrammi,
            listabookmarks,
            stations_csv,
            youtube_open: false,
            awaiting_shutdown: false,
            awaiting_reboot: false,
            awaiting_delete: None,
            speaker_corrente: None,
            awaiting_enroll: false,
            pending_enroll_audio: None,
            enroll_declined: false,
            speaker_gia_salutati: std::collections::HashSet::new(),
            ultimo_campione_audio: None,
            tx_output,
            finestre_bookmark: std::collections::HashMap::new(),
        }
    }

    pub fn comrecon(
        &mut self,
        comando: &str,
        api_key: &str,
        yt_key: &str,
        campione_audio: Option<&[f32]>,
    ) -> Result<bool, anyhow::Error> {
        if self.awaiting_enroll {
            self.awaiting_enroll = false;
            crate::vocalrecon::set_awaiting_confirmation(false);
            let nome_grezzo = comando
                .trim()
                .trim_matches(|c: char| c.is_ascii_punctuation())
                .trim();
            if let Some(audio) = self.pending_enroll_audio.take() {
                if nome_grezzo.is_empty() || nome_grezzo.eq_ignore_ascii_case("no") {
                    self.enroll_declined = true;
                    tts::speak(&msg_other(&self.messages, "speaker_enroll_declined", &[]))?;
                } else {
                    let nome = estrai_nome(
                        nome_grezzo,
                        &kw(&self.messages, "other_messages", "speaker_name_prefixes"),
                    );
                    match speaker_id::enroll(&nome, &audio) {
                        Ok(()) => tts::speak(&msg_other(
                            &self.messages,
                            "speaker_enrolled",
                            &[("{nome}", &nome)],
                        ))?,
                        Err(e) => {
                            eprintln!("⚠️ enrollment automatico fallito: {}", e);
                            tts::speak(&msg_other(&self.messages, "speaker_enroll_failed", &[]))?;
                        }
                    }
                }
            }
            return Ok(self.active);
        }
        self.speaker_corrente = campione_audio.and_then(|s| speaker_id::identify_speaker(s, 0.75));
        self.ultimo_campione_audio = campione_audio.map(|s| s.to_vec());
        if comando.starts_with("__GUI__") {
            let cmd = comando.trim_start_matches("__GUI__");
            self.esegui(cmd, api_key, yt_key)?;
            return Ok(self.active);
        }
        let cmd_lower = comando.to_lowercase();
        let pulisci_comando = |testo: String| -> String {
            testo
                .trim()
                .trim_matches(|c: char| c.is_ascii_punctuation())
                .trim()
                .to_string()
        };
        if !self.active {
            if contiene(&cmd_lower, std::slice::from_ref(&self.wakeword)) {
                self.active = true;
                let _ = self.tx_output.send(format!("🤖 {} attivo", self.botname));
                self.annuncia_speaker();
                let pulito = pulisci_comando(rimuovi_wakeword(&cmd_lower, &self.wakeword));
                self.saluta_se_nuovo_speaker()?;
                if pulito.is_empty() {
                    let msg = messaggio_casuale(&self.messages["welcome_messages"]);
                    tts::speak(&msg)?;
                } else {
                    println!(
                        "🤖 {}",
                        msg_other(
                            &self.messages,
                            "log_attivato_comando",
                            &[("{botname}", &self.botname), ("{comando}", &pulito)]
                        )
                    );
                    self.esegui(&pulito, api_key, yt_key)?;
                    self.proponi_enroll(campione_audio)?;
                }
            }
            return Ok(self.active);
        }
        let pulito = pulisci_comando(rimuovi_wakeword(&cmd_lower, &self.wakeword));
        self.annuncia_speaker();
        self.saluta_se_nuovo_speaker()?;
        if pulito.is_empty() {
            let msg = messaggio_casuale(&self.messages["welcome_messages"]);
            tts::speak(&msg)?;
        } else {
            self.esegui(&pulito, api_key, yt_key)?;
        }
        Ok(self.active)
    }

    fn annuncia_speaker(&self) {
        if let Some(speaker) = &self.speaker_corrente {
            let testo = msg_other(
                &self.messages,
                "speaker_recognized_log",
                &[("{speaker}", speaker)],
            );
            let msg_speaker = format!("🗣️ {}", testo);
            println!("{}", msg_speaker);
            let _ = self.tx_output.send(msg_speaker);
        }
    }

    fn saluta_se_nuovo_speaker(&mut self) -> Result<(), anyhow::Error> {
        if let Some(nome) = self.speaker_corrente.clone() {
            if self.speaker_gia_salutati.insert(nome.clone()) {
                let saluto = msg_other(
                    &self.messages,
                    "speaker_welcome_greeting",
                    &[("{speaker}", &capitalizza(&nome))],
                );
                tts::speak(&saluto)?;
            }
        }
        Ok(())
    }

    fn proponi_enroll(&mut self, campione_audio: Option<&[f32]>) -> Result<(), anyhow::Error> {
        if self.enroll_declined || self.speaker_corrente.is_some() || !speaker_id::is_active() {
            return Ok(());
        }
        if let Some(audio) = campione_audio {
            if audio.len() as f32 / 16_000.0 >= 1.0 {
                self.pending_enroll_audio = Some(audio.to_vec());
                self.awaiting_enroll = true;
                tts::speak(&msg_other(&self.messages, "speaker_ask_name", &[]))?;
            }
        }
        Ok(())
    }

    pub fn esegui(
        &mut self,
        comando: &str,
        api_key: &str,
        yt_key: &str,
    ) -> Result<(), anyhow::Error> {
        let c = adatta_lingua(&comando.to_lowercase(), &self.messages);
        let log_comando = msg_other(&self.messages, "log_comando", &[("{comando}", &c)]);
        println!("📝 {}", log_comando);
        let _ = self.tx_output.send(format!("📝 {}", log_comando));

        // Alias: match esatto (veloce), poi fuzzy (tollerante).
        // Il fuzzy vale solo se la frase ha lunghezza quasi uguale all'alias
        // (altrimenti "spegni la musica" ≈ "spegni il pc" o "mettimi la musica
        // di X" ≈ "mettimi la musica"), con soglia alta, e solo per azioni
        // sicure: spegni/riavvia passano SEMPRE dalla conferma vocale.
        let azione_alias = memory::alias_get(&c)
            .or_else(|| {
                memory::alias_simile(&c, 0.92)
                    .filter(|(k, _)| (c.len() as isize - k.len() as isize).abs() <= 3)
                    .map(|(_k, v)| v)
            })
            .filter(|a| AZIONI_ALIAS_SICURE.contains(&a.as_str()));
        if let Some(azione) = azione_alias {
            match azione.as_str() {
                "open_music_player" => {
                    let _ = azione_apri_music_player(&self.messages);
                    return Ok(());
                }
                "pause_music" => {
                    let _ = azione_pausa_musica(&self.messages);
                    return Ok(());
                }
                "resume_music" => {
                    let _ = azione_riprendi_musica(&self.messages);
                    return Ok(());
                }
                "stop_music" => {
                    let _ = azione_ferma_musica(&self.messages);
                    return Ok(());
                }
                "next_track" => {
                    let _ = azione_prossima_traccia(&self.messages);
                    return Ok(());
                }
                "previous_track" => {
                    let _ = azione_traccia_precedente(&self.messages);
                    return Ok(());
                }
                _ => {}
            }
        }

        let cmd_open = kw(&self.messages, "commands", "open");
        let cmd_close = kw(&self.messages, "commands", "close");
        let cmd_turnoff = kw(&self.messages, "commands", "turnoff");
        let cmd_restart = kw(&self.messages, "commands", "restart");
        let cmd_exit = kw(&self.messages, "commands", "exit");
        let cmd_reply = kw(&self.messages, "commands", "reply");
        let cmd_update = kw(&self.messages, "commands", "update");
        let cmd_upvol = kw(&self.messages, "commands", "upvol");
        let cmd_downvol = kw(&self.messages, "commands", "downvol");
        let cmd_setvol = kw(&self.messages, "commands", "setvol");
        let cmd_silent = kw(&self.messages, "commands", "silent");
        let cmd_mute = kw(&self.messages, "commands", "mute");
        let cmd_move = kw(&self.messages, "commands", "move");
        let cmd_create = kw(&self.messages, "commands", "create");
        let cmd_delete = kw(&self.messages, "commands", "delete");
        let cmd_forget = kw(&self.messages, "commands", "forget");
        let cmd_search = kw(&self.messages, "commands", "search");
        let cmd_stop = kw(&self.messages, "commands", "stop");
        let cmd_resume = kw(&self.messages, "commands", "resume");
        let cmd_forget_cache = kw(&self.messages, "commands", "forget_cache");
        let cmd_forget_alias = kw(&self.messages, "commands", "forget_alias");
        let cmd_forget_pref = kw(&self.messages, "commands", "forget_pref");
        let cmd_get_fact = kw(&self.messages, "commands", "get_fact");

        let obj_pc = kw(&self.messages, "objects", "pc");
        let obj_program = kw(&self.messages, "objects", "program");
        let obj_list = kw(&self.messages, "objects", "list");
        let obj_internet = kw(&self.messages, "objects", "internet");
        let obj_music = kw(&self.messages, "objects", "music");
        let obj_filemanager = kw(&self.messages, "objects", "filemanager");
        let obj_folder = kw(&self.messages, "objects", "folder");
        let obj_update_full = kw(&self.messages, "objects", "update_full");

        let msg_conferma = msg_other(&self.messages, "command_confirmation", &[]);
        let msg_radio_list = msg_other(&self.messages, "radio_list", &[]);
        let msg_radio_fav_added = msg_other(&self.messages, "radio_favorite_added", &[]);
        let msg_radio_fav_already = msg_other(&self.messages, "radio_favorite_already", &[]);
        let msg_radio_fav_none = msg_other(&self.messages, "radio_favorite_none", &[]);
        let msg_update = msg_other(&self.messages, "update_in_progress", &[]);
        let msg_browser_on = msg_other(&self.messages, "browser_opened", &[]);
        let msg_youtube_on = msg_other(&self.messages, "youtube_opened", &[]);
        let msg_cancelled = msg_other(&self.messages, "shutdown_cancelled", &[]);
        let msg_reboot_ok = msg_other(&self.messages, "reboot_executed", &[]);
        let shutdown_msgs = &self.messages["other_messages"]["shutdown_executed"];
        let msg_program_opened = msg_other(&self.messages, "program_opened", &[]);
        let msg_program_closed = msg_other(&self.messages, "program_closed", &[]);
        let msg_program_not_found = msg_error(&self.messages, "program_not_found", &[]);
        let msg_not_recognized = msg_error(&self.messages, "command_not_recognized", &[]);
        let msg_volume_set = msg_other(&self.messages, "volume_set", &[]);
        let msg_volume_increased = msg_other(&self.messages, "volume_increased", &[]);
        let msg_volume_decreased = msg_other(&self.messages, "volume_decreased", &[]);
        let msg_volume_muted = msg_other(&self.messages, "volume_muted", &[]);
        let msg_muted = msg_other(&self.messages, "muted_confirmation", &[]);

        // ── CONFERME ─────────────────────────────────────────────────────────
        if self.awaiting_shutdown || self.awaiting_reboot || self.awaiting_delete.is_some() {
            if c.contains("no") {
                self.awaiting_shutdown = false;
                self.awaiting_reboot = false;
                self.awaiting_delete = None;
                crate::vocalrecon::set_awaiting_confirmation(false);
                tts::speak(&msg_cancelled)?;
                return Ok(());
            } else if contiene(&c, &cmd_reply) {
                crate::vocalrecon::set_awaiting_confirmation(false);
                if self.awaiting_shutdown {
                    self.awaiting_shutdown = false;
                    let _ = memory::fatto_conferma(
                        "comando_confermato:spegni_pc",
                        serde_json::json!(true),
                    );
                    let msg = messaggio_casuale(shutdown_msgs);
                    tts::speak(&msg)?;
                    let saluto = messaggio_casuale(&self.messages["goodbye_messages"]);
                    tts::speak(&saluto)?;
                    system::shutdown();
                } else if self.awaiting_reboot {
                    self.awaiting_reboot = false;
                    let _ = memory::fatto_conferma(
                        "comando_confermato:riavvia_pc",
                        serde_json::json!(true),
                    );
                    tts::speak(&msg_reboot_ok)?;
                    system::reboot();
                } else if let Some(percorso) = self.awaiting_delete.take() {
                    let msg = system::cancella_file(&percorso);
                    let _ = memory::invalida_percorso(std::path::Path::new(&percorso));
                    tts::speak(&msg)?;
                }
                return Ok(());
            }
            self.awaiting_shutdown = false;
            self.awaiting_reboot = false;
            self.awaiting_delete = None;
            crate::vocalrecon::set_awaiting_confirmation(false);
        }

        // ── STAI ZITTO / SILENZIO ────────────────────────────────────────────
        if contiene(&c, &cmd_mute) {
            tts::speak(&msg_muted)?;
            self.active = false;
            self.awaiting_shutdown = false;
            self.awaiting_reboot = false;
            self.awaiting_delete = None;
            let waiting_msg = msg_other(
                &self.messages,
                "waiting_wakeword",
                &[("{botname}", &self.botname)],
            );
            let _ = self.tx_output.send(waiting_msg);
            return Ok(());
        }

        // ── GESTIONE FILE ────────────────────────────────────────────────────
        if contiene(&c, &cmd_move) {
            match estrai_sorgente_destinazione(&c, &cmd_move) {
                Some((sorgente, destinazione)) => {
                    let sorgente = normalizza_percorso_vocale(&sorgente);
                    let destinazione = match system::risolvi_cartella_comune(
                        &destinazione.trim().to_lowercase(),
                    ) {
                        Some(base) => base.to_string_lossy().to_string(),
                        None => normalizza_percorso_vocale(&destinazione),
                    };
                    let msg = system::sposta_file(&sorgente, &destinazione);
                    let _ = memory::invalida_percorso(std::path::Path::new(&sorgente));
                    tts::speak(&msg)?;
                }
                None => {
                    tts::speak(&msg_not_recognized)?;
                }
            }
            return Ok(());
        }
        if contiene(&c, &cmd_create) && contiene(&c, &obj_folder) {
            let mut parole_chiave = obj_folder.clone();
            parole_chiave.extend(cmd_create.iter().cloned());
            match estrai_dopo(&c, &parole_chiave) {
                Some(testo) => {
                    let luogo_risolto = estrai_nome_e_luogo(&testo).and_then(|(nome, luogo)| {
                        system::risolvi_cartella_comune(&luogo).map(|base| base.join(nome))
                    });
                    let msg = match luogo_risolto {
                        Some(percorso) => system::crea_directory(&percorso.to_string_lossy()),
                        None => system::crea_directory(&normalizza_percorso_vocale(&testo)),
                    };
                    tts::speak(&msg)?;
                }
                None => {
                    tts::speak(&msg_not_recognized)?;
                }
            }
            return Ok(());
        }
        if contiene(&c, &cmd_delete) {
            let mut parole_chiave = obj_folder.clone();
            parole_chiave.push("file".to_string());
            parole_chiave.extend(cmd_delete.iter().cloned());
            match estrai_dopo(&c, &parole_chiave) {
                Some(testo) => {
                    let luogo_risolto = estrai_nome_e_luogo(&testo).and_then(|(nome, luogo)| {
                        system::risolvi_cartella_comune(&luogo).map(|base| base.join(nome))
                    });
                    let percorso = match luogo_risolto {
                        Some(p) => p.to_string_lossy().to_string(),
                        None => normalizza_percorso_vocale(&testo),
                    };
                    self.awaiting_delete = Some(percorso);
                    tts::speak(&msg_conferma)?;
                    crate::vocalrecon::set_awaiting_confirmation(true);
                }
                None => {
                    tts::speak(&msg_not_recognized)?;
                }
            }
            return Ok(());
        }

        // ── MEMORIA: dove sta la musica / dimentica ─────────────────────────
        if c.contains("dove")
            && (c.contains("musica") || c.contains("canzoni") || c.contains("brani"))
        {
            match memory::music_roots() {
                Some(radici) => {
                    let lista = radici
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ");
                    tts::speak(&msg_other(
                        &self.messages,
                        "music_roots_found",
                        &[("{paths}", &lista)],
                    ))?;
                }
                None => {
                    tts::speak(&msg_other(&self.messages, "music_roots_unknown", &[]))?;
                }
            }
            return Ok(());
        }
        if contiene(&c, &cmd_forget) || (c.contains("dimentica") && c.contains("musica")) {
            if let Err(e) = memory::forget_music_roots() {
                eprintln!(
                    "⚠️  {}",
                    msg_other(
                        &self.messages,
                        "music_root_forget_error",
                        &[("{error}", &e.to_string())]
                    )
                );
            }
            tts::speak(&msg_other(&self.messages, "music_root_forgotten", &[]))?;
            return Ok(());
        }
        if contiene(&c, &cmd_forget_cache) || (c.contains("dimentica") && c.contains("cache")) {
            let query = c
                .replace("dimentica la cache per", "")
                .replace("dimentica la cache di", "")
                .replace("dimentica la cache", "")
                .replace("cancella la cache per", "")
                .replace("cancella la cache di", "")
                .replace("cancella la cache", "")
                .replace("svuota la cache per", "")
                .replace("svuota la cache di", "")
                .replace("svuota la cache", "")
                .trim()
                .to_string();
            if query.is_empty() {
                if let Ok(mem) = std::fs::read_to_string(
                    std::env::var("HOME").unwrap_or_default()
                        + "/.config/assistente-rs/memory.json",
                ) {
                    let mut json: serde_json::Value =
                        serde_json::from_str(&mem).unwrap_or(serde_json::json!({}));
                    if let Some(entries) = json["entries"].as_object_mut() {
                        entries
                            .retain(|k, _| !k.starts_with("musica:") && !k.starts_with("files:"));
                    }
                    let _ = std::fs::write(
                        std::env::var("HOME").unwrap_or_default()
                            + "/.config/assistente-rs/memory.json",
                        serde_json::to_string_pretty(&json).unwrap_or_default(),
                    );
                }
                tts::speak(&msg_other(&self.messages, "music_forgotten_cache_all", &[]))?;
            } else {
                if let Err(e) = memory::forget_musica(&query) {
                    eprintln!("⚠️ {}", e);
                }
                tts::speak(&msg_other(
                    &self.messages,
                    "cache_forgotten",
                    &[("{query}", &query)],
                ))?;
            }
            return Ok(());
        }
        if contiene(&c, &cmd_forget_alias) || (c.contains("dimentica") && c.contains("comando")) {
            let frase = c
                .replace("dimentica il comando", "")
                .replace("cancella il comando", "")
                .replace("dimentica l'alias", "")
                .trim()
                .to_string();
            if !frase.is_empty() {
                match memory::alias_forget(&frase) {
                    Ok(_) => tts::speak(&msg_other(
                        &self.messages,
                        "alias_forgotten",
                        &[("{frase}", &frase)],
                    ))?,
                    Err(e) => {
                        eprintln!("⚠️ {}", e);
                        tts::speak(&msg_other(
                            &self.messages,
                            "alias_not_found",
                            &[("{frase}", &frase)],
                        ))?;
                    }
                }
                return Ok(());
            }
        }
        if c.contains("dimentica") && c.contains("fatto") {
            let chiave = c
                .replace("dimentica il fatto", "")
                .replace("dimentica fatto", "")
                .trim()
                .to_string();
            if !chiave.is_empty() {
                if let Err(e) = memory::fatto_forget(&chiave) {
                    eprintln!("⚠️ {}", e);
                }
                tts::speak(&msg_other(
                    &self.messages,
                    "fatto_forgotten",
                    &[("{chiave}", &chiave)],
                ))?;
                return Ok(());
            }
        }
        if contiene(&c, &cmd_forget_pref) || (c.contains("dimentica") && c.contains("preferenza")) {
            let chiave = c
                .replace("dimentica la preferenza", "")
                .replace("cancella la preferenza", "")
                .replace("rimuovi la preferenza", "")
                .trim()
                .to_string();
            if !chiave.is_empty() {
                if let Err(e) = memory::pref_forget(&chiave) {
                    eprintln!("⚠️ {}", e);
                }
                tts::speak(&msg_other(
                    &self.messages,
                    "pref_forgotten",
                    &[("{chiave}", &chiave)],
                ))?;
                return Ok(());
            }
        }
        if contiene(&c, &cmd_get_fact) {
            let chiave = c
                .replace("qual è il fatto", "")
                .replace("quale è il fatto", "")
                .replace("dimmi il fatto", "")
                .replace("cosa sai di", "")
                .trim()
                .to_string();
            if !chiave.is_empty() {
                match memory::fatto_get(&chiave) {
                    Some(valore) => tts::speak(&msg_other(
                        &self.messages,
                        "fatto_get_response",
                        &[("{chiave}", &chiave), ("{valore}", &valore.to_string())],
                    ))?,
                    None => tts::speak(&msg_other(
                        &self.messages,
                        "fatto_not_found",
                        &[("{chiave}", &chiave)],
                    ))?,
                }
                return Ok(());
            }
        }

        // ── CORREZIONE VOCALE DEL PARLANTE ──────────────────────────────────
        if speaker_id::is_active() {
            let prefissi_nome = kw(&self.messages, "other_messages", "speaker_name_prefixes");
            if let Some(nome_detto) = estrai_correzione_nome(&c, &prefissi_nome) {
                if let Some(nome_registrato) = speaker_id::nome_registrato(&nome_detto) {
                    if let Some(audio) = self.ultimo_campione_audio.clone() {
                        let rinforzato = speaker_id::rinforza(&nome_registrato, &audio);
                        let chiave = if rinforzato {
                            "speaker_correction_confirmed"
                        } else {
                            "speaker_correction_failed"
                        };
                        let msg = msg_other(
                            &self.messages,
                            chiave,
                            &[("{speaker}", &capitalizza(&nome_registrato))],
                        );
                        tts::speak(&msg)?;
                        if rinforzato {
                            self.speaker_corrente = Some(nome_registrato);
                        }
                        return Ok(());
                    }
                }
            }
        }

        // ── RADIO ────────────────────────────────────────────────────────────
        if c.contains("radio") {
            if c.contains("preferit") {
                match radio::aggiungi_preferito(&c, &self.stations_csv) {
                    Ok(radio::EsitoPreferito::Aggiunta(nome)) => {
                        tts::speak(&msg_radio_fav_added.replace("{stazione}", &nome))?
                    }
                    Ok(radio::EsitoPreferito::GiaPresente(nome)) => {
                        tts::speak(&msg_radio_fav_already.replace("{stazione}", &nome))?
                    }
                    Ok(radio::EsitoPreferito::NessunaRadio) => tts::speak(&msg_radio_fav_none)?,
                    Err(e) => {
                        eprintln!("⚠️ radio::aggiungi_preferito fallito: {}", e);
                        tts::speak(&msg_not_recognized)?;
                    }
                }
            } else if contiene(&c, &cmd_turnoff) || contiene(&c, &cmd_close) {
                let _ = azione_stop_radio(&self.messages);
            } else if contiene(&c, &obj_list) {
                let lista = radio::lista_stazioni(&self.stations_csv);
                println!("{}", lista);
                crate::ui::mostra_nota(&lista);
                tts::speak(&msg_radio_list)?;
            } else if c.contains("volume")
                || contiene(&c, &cmd_upvol)
                || contiene(&c, &cmd_downvol)
                || contiene(&c, &cmd_setvol)
                || contiene(&c, &cmd_silent)
            {
                if let Ok(cfg) = crate::config::load_config() {
                    let vol_cfg = system::VolumeCfg {
                        cmd_setvol: &cmd_setvol,
                        cmd_upvol: &cmd_upvol,
                        cmd_downvol: &cmd_downvol,
                        cmd_silent: &cmd_silent,
                        msg_volume_set: &msg_volume_set,
                        msg_volume_increased: &msg_volume_increased,
                        msg_volume_decreased: &msg_volume_decreased,
                        msg_volume_muted: &msg_volume_muted,
                    };
                    let risultato = system::set_volume(&c, cfg.deltavolume, &vol_cfg);
                    if let Some(msg) = risultato {
                        tts::speak_silent(&msg)?;
                    } else {
                        tts::speak_silent(&msg_not_recognized)?;
                    }
                }
            } else {
                radio::search_and_play(&c, &self.stations_csv);
            }
            return Ok(());
        }

        // ── MUSICA (hardcoded: veloce e deterministico) ──────────────────────
        // ⚠️ Questo blocco DEVE venire prima di APRI, altrimenti "apri X con Y"
        // o "mettimi X" vengono intercettati dal blocco APRI e la query
        // musicale viene ignorata.
        if !contiene(&c, &cmd_close)
            && !contiene(&c, &cmd_stop)
            && !contiene(&c, &cmd_resume)
            && !c.contains("youtube")
        {
            if let Some((query, avvia)) = estrai_richiesta_musica(&c, &self.messages) {
                if query.is_empty() {
                    let _ = azione_apri_music_player(&self.messages);
                } else {
                    tts::speak(&msg_other(
                        &self.messages,
                        "music_searching",
                        &[("{query}", &query)],
                    ))?;
                    let risultato = if avvia {
                        azione_play_files(&query, &self.messages)
                    } else {
                        azione_add_to_playlist(&query, &self.messages)
                    };
                    match risultato {
                        Ok(0) => {
                            tts::speak(&msg_other(
                                &self.messages,
                                "music_not_found",
                                &[("{query}", &query)],
                            ))?;
                        }
                        Ok(n) => {
                            let n_str = n.to_string();
                            let msg = msg_other(&self.messages, "music_added", &[("{n}", &n_str)]);
                            let _ = self.tx_output.send(format!("🎵 {}: {}", self.botname, msg));
                            tts::speak(&msg)?;
                        }
                        Err(err) => {
                            eprintln!("❌ {}: {}", self.botname, err);
                            let _ = self.tx_output.send(format!("❌ {}: {}", self.botname, err));
                        }
                    }
                }
                return Ok(());
            }
        }
        // ── PROSSIMA / PRECEDENTE TRACCIA ────────────────────────────────────
        let cmd_next = kw(&self.messages, "commands", "next");
        let cmd_previous = kw(&self.messages, "commands", "previous");

        if contiene(&c, &cmd_next) && !contiene(&c, &cmd_close) && !contiene(&c, &cmd_stop) {
            let _ = azione_prossima_traccia(&self.messages);
            return Ok(());
        }
        if contiene(&c, &cmd_previous) && !contiene(&c, &cmd_close) {
            let _ = azione_traccia_precedente(&self.messages);
            return Ok(());
        }
        // ── FERMA / RIPRENDI MUSICA ──────────────────────────────────────────
        if contiene(&c, &cmd_stop)
            && (contiene(&c, &obj_music)
                || c.contains("musica")
                || c.contains("canzone")
                || c.contains("brano"))
            && !contiene(&c, &cmd_close)
        {
            let _ = azione_pausa_musica(&self.messages);
            return Ok(());
        }
        if contiene(&c, &cmd_resume)
            && (contiene(&c, &obj_music)
                || c.contains("musica")
                || c.contains("canzone")
                || c.contains("brano"))
        {
            let _ = azione_riprendi_musica(&self.messages);
            return Ok(());
        }

        // ── SPEGNI LA MUSICA (≠ spegni il PC) ────────────────────────────────
        if contiene(&c, &cmd_turnoff)
            && !contiene(&c, &obj_pc)
            && (c.contains("musica")
                || c.contains("canzon")
                || c.contains("brano")
                || c.contains("playlist")
                || c.contains("player"))
        {
            let _ = azione_ferma_musica(&self.messages);
            return Ok(());
        }

        // ── YOUTUBE ──────────────────────────────────────────────────────────
        let continua_ricerca_yt =
            self.youtube_open && (contiene(&c, &cmd_search) || c.contains("cerca"));
        let vuole_chiudere = contiene(&c, &cmd_close);
        if (c.contains("youtube") || continua_ricerca_yt) && !vuole_chiudere {
            let vuole_cercare = contiene(&c, &cmd_search) || c.contains("cerca");
            if contiene(&c, &cmd_open) && !vuole_cercare {
                tts::speak(&msg_youtube_on)?;
                if let Ok(cfg) = crate::config::load_config() {
                    if let Some(id) =
                        apri_finestra_dedicata_tracciata(&cfg.browser, "https://www.youtube.com")
                    {
                        self.finestre_bookmark.insert("youtube".to_string(), id);
                    }
                } else {
                    let _ = webbrowser::open("https://www.youtube.com");
                }
                self.youtube_open = true;
                return Ok(());
            }
            // Frase semplice "cerca su youtube <query>": ricerca con l'API di
            // YouTube (apre solo il primo risultato, ripiega sulla pagina dei
            // risultati se l'API manca o non trova nulla).
            // Qualunque altra formulazione ("cerca X su youtube con la
            // canzone Y", ecc.): l'IA ricava la query e si apre la pagina di
            // ricerca di YouTube, senza usare l'API.
            let query_semplice = Regex::new(r"(?i)cerca su youtube\s+(.+)")
                .unwrap()
                .captures(&c)
                .map(|m| m[1].trim().to_string());
            let url_ricerca = |q: &str| {
                format!(
                    "https://www.youtube.com/results?search_query={}",
                    urlencoding::encode(q)
                )
            };
            let url = if let Some(query) = query_semplice {
                let primo_video = if !yt_key.is_empty() {
                    crate::ai::search_youtube(&query, yt_key, 1)
                        .ok()
                        .and_then(|urls| urls.into_iter().next())
                } else {
                    None
                };
                primo_video.unwrap_or_else(|| url_ricerca(&query))
            } else {
                let query_ia = if !api_key.is_empty() {
                    crate::ai::estrai_query_youtube(&c, api_key)
                        .ok()
                        .filter(|q| !q.is_empty())
                } else {
                    None
                };
                let query = query_ia.unwrap_or_else(|| {
                    c.replace("su youtube", "").replace("cerca", "").trim().to_string()
                });
                println!("🔎 Query YouTube: {}", query);
                url_ricerca(&query)
            };
            let _ = webbrowser::open(&url);
            if c.contains("youtube") {
                self.youtube_open = true;
            }
            return Ok(());
        }

        // ── PREFERENZE ───────────────────────────────────────────────────────
        if c.contains("imposta") && (c.contains("predefinit") || c.contains("preferenza")) {
            if c.contains("volume") {
                if let Some(n) = c
                    .split_whitespace()
                    .filter_map(|w| w.parse::<u8>().ok())
                    .next()
                {
                    if let Err(e) = memory::pref_set("volume_default", serde_json::json!(n), true) {
                        eprintln!("⚠️ {}", e);
                    } else {
                        tts::speak(&msg_other(
                            &self.messages,
                            "pref_set_confirmation",
                            &[("{valore}", &format!("volume {}%", n))],
                        ))?;
                    }
                    return Ok(());
                }
            }
            let re =
                Regex::new(r"imposta\s+la\s+(?:preferenza|predefinit[oa])\s+(\w+)\s+a\s+(.+)$")
                    .ok();
            if let Some(re) = re {
                if let Some(caps) = re.captures(&c) {
                    let chiave = caps.get(1).unwrap().as_str().to_string();
                    let valore = caps.get(2).unwrap().as_str().trim().to_string();
                    if let Err(e) = memory::pref_set(&chiave, serde_json::json!(valore), true) {
                        eprintln!("⚠️ {}", e);
                    } else {
                        tts::speak(&msg_other(
                            &self.messages,
                            "pref_set_confirmation",
                            &[("{valore}", &format!("{} = {}", chiave, valore))],
                        ))?;
                    }
                    return Ok(());
                }
            }
        }
        if c.contains("preferenza")
            && (c.contains("qual")
                || c.contains("quale")
                || c.contains("dimmi")
                || c.contains("ricordi"))
        {
            if c.contains("volume") {
                match memory::pref_get("volume_default", 365 * 24 * 3600) {
                    Some(v) => tts::speak(&msg_other(
                        &self.messages,
                        "pref_get_response",
                        &[("{valore}", &format!("volume {}%", v))],
                    ))?,
                    None => tts::speak(&msg_other(&self.messages, "pref_not_found", &[]))?,
                }
                return Ok(());
            }
            let re = Regex::new(r"preferenza\s+(\w+)").ok();
            if let Some(re) = re {
                if let Some(caps) = re.captures(&c) {
                    let chiave = caps.get(1).unwrap().as_str().to_string();
                    match memory::pref_get(&chiave, 365 * 24 * 3600) {
                        Some(v) => tts::speak(&msg_other(
                            &self.messages,
                            "pref_get_response",
                            &[("{valore}", &v.to_string())],
                        ))?,
                        None => tts::speak(&msg_other(&self.messages, "pref_not_found", &[]))?,
                    }
                    return Ok(());
                }
            }
        }

        // ── VOLUME ───────────────────────────────────────────────────────────
        if c.contains("volume")
            || contiene(&c, &cmd_upvol)
            || contiene(&c, &cmd_downvol)
            || contiene(&c, &cmd_setvol)
            || contiene(&c, &cmd_silent)
        {
            if let Ok(cfg) = crate::config::load_config() {
                let ha_numero = c.split_whitespace().any(|w| w.parse::<u8>().is_ok());
                if !ha_numero && (contiene(&c, &cmd_setvol) || c.contains("volume")) {
                    if let Some(pref) = memory::pref_get("volume_default", 365 * 24 * 3600) {
                        if let Some(n) = pref.as_u64() {
                            let _ = std::process::Command::new("pactl")
                                .args(["set-sink-volume", "@DEFAULT_SINK@", &format!("{}%", n)])
                                .status();
                            let msg = msg_other(
                                &self.messages,
                                "volume_set",
                                &[("{percent}", &n.to_string())],
                            );
                            tts::speak_silent(&msg)?;
                            return Ok(());
                        }
                    }
                }
                let vol_cfg = system::VolumeCfg {
                    cmd_setvol: &cmd_setvol,
                    cmd_upvol: &cmd_upvol,
                    cmd_downvol: &cmd_downvol,
                    cmd_silent: &cmd_silent,
                    msg_volume_set: &msg_volume_set,
                    msg_volume_increased: &msg_volume_increased,
                    msg_volume_decreased: &msg_volume_decreased,
                    msg_volume_muted: &msg_volume_muted,
                };
                let risultato = system::set_volume(&c, cfg.deltavolume, &vol_cfg);
                if let Some(msg) = risultato {
                    tts::speak_silent(&msg)?;
                } else {
                    tts::speak_silent(&msg_not_recognized)?;
                }
            }
            return Ok(());
        }

        // ── AGGIORNAMENTO SISTEMA ────────────────────────────────────────────
        if contiene(&c, &cmd_update) && contiene(&c, &obj_pc) {
            tts::speak(&msg_update)?;
            let msg_completed = msg_other(&self.messages, "update_completed", &[]);
            let completo = obj_update_full.iter().any(|w| c.contains(w.as_str()));
            system::aggiorna_sistema(msg_completed, completo);
            return Ok(());
        }

        // ── SPEGNI / RIAVVIA PC ──────────────────────────────────────────────
        if contiene(&c, &cmd_turnoff) && contiene(&c, &obj_pc) {
            tts::speak(&msg_conferma)?;
            self.awaiting_shutdown = true;
            crate::vocalrecon::set_awaiting_confirmation(true);
            return Ok(());
        }
        if contiene(&c, &cmd_restart) && contiene(&c, &obj_pc) {
            tts::speak(&msg_conferma)?;
            self.awaiting_reboot = true;
            crate::vocalrecon::set_awaiting_confirmation(true);
            return Ok(());
        }

        // ── CHIUDI ASSISTENTE ────────────────────────────────────────────────
        let solo_cmd_exit = cmd_exit.iter().any(|w| c.trim() == w);
        if (contiene(&c, &cmd_exit) && contiene(&c, &obj_program)) || solo_cmd_exit {
            let saluto = messaggio_casuale(&self.messages["goodbye_messages"]);
            println!("🤖 {}: {}", self.botname, saluto);
            tts::speak(&saluto)?;
            std::thread::sleep(std::time::Duration::from_secs(2));
            let _ = self.tx_output.send("__EXIT__".to_string());
            return Ok(());
        }

        // ── APRI ─────────────────────────────────────────────────────────────
        // Nota: il blocco MUSICA è stato spostato PRIMA, quindi qui
        // arriviamo solo se non c'era una query musicale.
        if contiene(&c, &cmd_open) {
            if obj_filemanager.iter().all(|w| c.contains(w.as_str())) {
                system::apri_gestore_file(".");
                return Ok(());
            }
            if contiene(&c, &obj_internet) {
                let _ = webbrowser::open("https://www.google.it");
                tts::speak(&msg_browser_on)?;
                if c.contains("youtube") {
                    self.youtube_open = true;
                }
                return Ok(());
            }
            if contiene(&c, &obj_music) {
                let _ = azione_apri_music_player(&self.messages);
                return Ok(());
            }
            if self.apri_bookmark(&c) {
                return Ok(());
            }

            // Esegui l'apertura del programma
            match system::apri_programma(&c, &self.listaprogrammi) {
                Some(nome) => {
                    tts::speak(&msg_program_opened.replace("{programma}", &nome))?;
                }
                None => {
                    if c.trim() == "aprimi" || c.trim() == "apri" {
                        tts::speak(&msg_other(&self.messages, "apri_cosa", &[]))?;
                    } else {
                        tts::speak(&msg_program_not_found.replace("{program}", &c))?;
                    }
                }
            }

            // ─── FRASE COMPOSTA: "apri X e metti Y" ────────────────────────
            let congiunzioni = [" e ", " poi ", " quindi ", " dopo ", " e poi "];
            for cong in congiunzioni {
                if let Some(pos) = c.find(cong) {
                    let seconda_parte = c[pos + cong.len()..].trim().to_string();
                    if !seconda_parte.is_empty() {
                        println!("🔗 Frase composta: eseguo anche '{}'", seconda_parte);
                        let _ = self.esegui(&seconda_parte, api_key, yt_key);
                    }
                    break;
                }
            }
            return Ok(());
        }

        // ── CHIUDI ───────────────────────────────────────────────────────────
        if contiene(&c, &cmd_close) {
            if self.chiudi_bookmark(&c) {
                return Ok(());
            }
            if contiene(&c, &obj_internet) {
                self.youtube_open = false;
                let _ = azione_close_browser(&self.messages);
                return Ok(());
            }
            if contiene(&c, &obj_music) {
                let _ = azione_ferma_musica(&self.messages);
                return Ok(());
            }
            match system::chiudi_programma(&c, &self.listaprogrammi) {
                Some(nome) => {
                    tts::speak(&msg_program_closed.replace("{programma}", &nome))?;
                }
                None => {
                    tts::speak(&msg_not_recognized)?;
                }
            }
            return Ok(());
        }

        // ── FALLBACK AI / ACTION AGENT ───────────────────────────────────────
        if !api_key.is_empty() {
            let (browser, musicplayer) = match crate::config::load_config() {
                Ok(cfg) => (cfg.browser, cfg.musicplayer),
                Err(_) => (String::new(), String::new()),
            };
            let programmi = lista_programmi_per_ai(&self.listaprogrammi, 150);
            let contesto = costruisci_contesto();
            match crate::ai::ask_groq_agent(
                &c,
                api_key,
                &browser,
                &musicplayer,
                &programmi,
                &contesto,
            ) {
                Ok(mut piano) => {
                    let plan_str = piano.to_string();
                    println!(
                        "🧠 {}",
                        msg_other(
                            &self.messages,
                            "ai_plan_generated",
                            &[("{plan}", &plan_str)]
                        )
                    );
                    let _ = self.tx_output.send(format!(
                        "🧠 {}",
                        msg_other(
                            &self.messages,
                            "ai_plan_generated",
                            &[("{plan}", &plan_str)]
                        )
                    ));
                    // Spegni/riavvia: mai senza conferma vocale, e solo se
                    // l'utente ha nominato il computer ("spegni la musica"
                    // non deve mai spegnere il PC).
                    let parla_di_pc = contiene(&c, &obj_pc);
                    let mut chiede_spegni = false;
                    let mut chiede_riavvia = false;
                    if let Some(actions) = piano["actions"].as_array_mut() {
                        actions.retain(|a| match a["action"].as_str() {
                            Some("shutdown_pc") => {
                                chiede_spegni = parla_di_pc;
                                false
                            }
                            Some("reboot_pc") => {
                                chiede_riavvia = parla_di_pc;
                                false
                            }
                            _ => true,
                        });
                    }
                    match esegui_piano_ai(&piano, &self.messages) {
                        Ok(0) => {}
                        Ok(n) => {
                            let msg = msg_other(
                                &self.messages,
                                "ai_actions_executed",
                                &[("{n}", &n.to_string())],
                            );
                            println!("🤖 {}", msg);
                            let _ = self.tx_output.send(format!("🤖 {}", msg));
                            if let Some(actions) = piano["actions"].as_array() {
                                if actions.len() == 1 {
                                    if let Some(azione) = actions[0]["action"].as_str() {
                                        if AZIONI_ALIAS_SICURE.contains(&azione) {
                                            let _ = memory::alias_set(&c, azione);
                                        }
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            let msg = msg_error(&self.messages, "ai_action_failed", &[]);
                            eprintln!("❌ {}: {}", self.botname, err);
                            let _ = self.tx_output.send(format!("❌ {}: {}", msg, err));
                        }
                    }
                    if chiede_spegni {
                        tts::speak(&msg_conferma)?;
                        self.awaiting_shutdown = true;
                        crate::vocalrecon::set_awaiting_confirmation(true);
                    } else if chiede_riavvia {
                        tts::speak(&msg_conferma)?;
                        self.awaiting_reboot = true;
                        crate::vocalrecon::set_awaiting_confirmation(true);
                    }
                }
                Err(err) => {
                    let msg = msg_error(&self.messages, "ai_service_error", &[]);
                    eprintln!("❌ {}: {}", self.botname, err);
                    let _ = self.tx_output.send(format!("❌ {}: {}", msg, err));
                }
            }
        }

        Ok(())
    }

    fn apri_bookmark(&mut self, comando: &str) -> bool {
        use std::fs::File;
        use std::io::{BufRead, BufReader};
        let stopword = kw(&self.messages, "objects", "bookmark_stopwords");
        let file = match File::open(&self.listabookmarks) {
            Ok(f) => f,
            Err(_) => return false,
        };
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let line = line.trim().to_string();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((nome, url)) = line.split_once('=') {
                let nome = nome.trim();
                let url = url.trim();
                if bookmark_corrisponde(comando, nome, &stopword) {
                    if nome.to_lowercase().contains("youtube") {
                        if let Ok(cfg) = crate::config::load_config() {
                            if let Some(id) = apri_finestra_dedicata_tracciata(&cfg.browser, url) {
                                self.finestre_bookmark.insert(nome.to_lowercase(), id);
                            }
                        } else {
                            let _ = webbrowser::open(url);
                        }
                        self.youtube_open = true;
                    } else {
                        let _ = webbrowser::open(url);
                    }
                    let msg = msg_other(&self.messages, "program_opened", &[("{programma}", nome)]);
                    let _ = tts::speak(&msg);
                    return true;
                }
            }
        }
        false
    }

    fn chiudi_bookmark(&mut self, comando: &str) -> bool {
        use std::fs::File;
        use std::io::{BufRead, BufReader};
        let stopword = kw(&self.messages, "objects", "bookmark_stopwords");
        let file = match File::open(&self.listabookmarks) {
            Ok(f) => f,
            Err(_) => return false,
        };
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let line = line.trim().to_string();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((nome, _url)) = line.split_once('=') {
                let nome = nome.trim();
                if bookmark_corrisponde(comando, nome, &stopword) {
                    let chiave = nome.to_lowercase();
                    if let Some(id) = self.finestre_bookmark.remove(&chiave) {
                        chiudi_finestra_id(&id);
                    } else {
                        chiudi_finestra_titolo(nome);
                    }
                    let msg = if nome.to_lowercase().contains("youtube") {
                        self.youtube_open = false;
                        msg_other(&self.messages, "youtube_closed", &[])
                    } else {
                        msg_other(&self.messages, "program_closed", &[("{programma}", nome)])
                    };
                    let _ = tts::speak(&msg);
                    return true;
                }
            }
        }
        false
    }
}

/// Riconosce richieste musicali leggendo verbi, sostantivi e preposizioni
/// da `messages_it.json` → `music_patterns`. In questo modo, cambiando
/// lingua nel JSON, il riconoscimento si adatta senza ricompilare.
/// Priorità:
/// 1. Caso speciale "apri X con Y" → estrae Y come query musicale.
/// 2. Regex "musica/canzoni/brani" classica.
/// 3. Regex "verbo + qualcosa" per frasi senza "musica".
fn estrai_richiesta_musica(cmd: &str, messages: &Value) -> Option<(String, bool)> {
    println!("🔍 estrai_richiesta_musica: cmd='{}'", cmd);
    // Caso speciale: "apri X con Y" → Y è la query musicale.
    let re_apri_con = Regex::new(
        r"(?:apri|aprimi|metti|mettimi)\s+\S+\s+con\s+(?:la\s+)?(?:musica\s+(?:di\s+)?)?(.+)$",
    )
    .ok()?;
    if let Some(caps) = re_apri_con.captures(cmd) {
        let query = caps.get(1).unwrap().as_str().trim().to_string();
        if !query.is_empty() {
            println!("🔍 Query estratta (re_query): '{}'", query);
            return Some((query, true)); // avvia
        }
    }

    let p = &messages["music_patterns"];

    let verbi_aggiungi: Vec<&str> = p["verbi_aggiungi"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let verbi_metti: Vec<&str> = p["verbi_metti"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let inizia_con_nome: Vec<&str> = p["inizia_con_nome"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let sostantivi_musica: Vec<&str> = p["sostantivi_musica"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let preposizioni_articolate: Vec<&str> = p["preposizioni_articolate"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let preposizioni_coda: Vec<&str> = p["preposizioni_coda"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let parole_coda: Vec<&str> = p["parole_coda"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let stopword_query: Vec<&str> = p["stopword_query"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let filler_iniziali: Vec<&str> = p["filler_iniziali"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();

    let aggiungi = verbi_aggiungi.iter().any(|v| cmd.contains(v));
    let metti = verbi_metti.iter().any(|v| cmd.contains(v));
    let inizia_con_nome = inizia_con_nome.iter().any(|v| cmd.starts_with(v));

    if !(aggiungi || metti || inizia_con_nome) {
        return None;
    }

    let sostantivi_re = sostantivi_musica.join("|");
    let preposizioni_re = preposizioni_articolate.join("|");
    let re_query_str = format!(
        r"(?:{})\s+(?:(?:{})\s+|dell'|d')?(.+)$",
        sostantivi_re, preposizioni_re
    );
    let re_query = Regex::new(&re_query_str).ok()?;

    let coda_preposizioni_re = preposizioni_coda.join("|");
    let coda_parole_re = parole_coda.join("|");
    let re_coda_str = format!(
        r"\s+(?:{})\s+(?:{})\b.*$",
        coda_preposizioni_re, coda_parole_re
    );
    let re_coda = Regex::new(&re_coda_str).ok()?;

    let grezza = re_query
        .captures(cmd)
        .map(|c| c.get(1).unwrap().as_str().to_string())
        .unwrap_or_default();

    let mut query = re_coda.replace(&grezza, "").trim().to_string();
    for sw in &stopword_query {
        query = query.replace(sw, "");
    }
    let query = query.trim().to_string();
    if !query.is_empty() {
        return Some((query, !aggiungi));
    }

    let verbi_metti_re = verbi_metti.join("|");
    let filler_re = filler_iniziali.join("|");
    let re_metti_str = format!(
        r"(?:{})(?:\s+sentire)?\s+(?:(?:{})\s+)*(.+)$",
        verbi_metti_re, filler_re
    );
    let re_metti = Regex::new(&re_metti_str).ok()?;
    let grezza_metti = re_metti
        .captures_iter(cmd)
        .last()
        .map(|c| c.get(1).unwrap().as_str().to_string())
        .unwrap_or_default();
    let query_metti = grezza_metti.trim().to_string();
    if query_metti.is_empty() {
        println!("🔍 Query vuota (verbi fallback)");
        return Some((String::new(), !aggiungi));
    }
    println!(
        "🔍 Query estratta (verbi fallback): '{}' (avvia: {})",
        query_metti, !aggiungi
    );
    Some((query_metti, !aggiungi))
}
