// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TecnoMas Engineering (Riccardo Masiero)

// src/memory.rs
//
// Memoria persistente dell'assistente: salva informazioni apprese durante
// l'uso in ~/.config/assistente-rs/memory.json.
//
// Struttura:
//   - music_roots: cartelle dove è stata trovata la musica dell'utente.
//   - entries: cache generica (files, musica) per chiave normalizzata.
//   - preferenze: scelte ricorrenti (esplicite o apprese).
//   - fatti: associazioni stabili apprese (richiedono conferme multiple).
//   - alias_comandi: frase utente → azione canonica.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Una voce generica di memoria (per cache di ricerche, ecc.).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub key: String,
    pub payload: serde_json::Value,
    pub updated_at: u64,
    #[serde(default)]
    pub hits: u64,
}

/// Preferenza utente. Le preferenze esplicite non scadono mai.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preferenza {
    pub valore: serde_json::Value,
    pub updated_at: u64,
    #[serde(default)]
    pub esplicita: bool,
    #[serde(default)]
    pub hits: u64,
}

/// Fatto appreso. Le conferme multiple evitano che un singolo errore
/// sovrascriva un fatto consolidato.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fatto {
    pub valore: serde_json::Value,
    pub updated_at: u64,
    #[serde(default)]
    pub conferme: u64,
}

/// Struttura del file memory.json.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Memory {
    // ─── Campi esistenti (invariati) ────────────────────────────────────
    #[serde(default)]
    pub music_roots: Vec<PathBuf>,
    #[serde(default)]
    pub music_roots_updated_at: u64,
    #[serde(default)]
    pub entries: HashMap<String, MemoryEntry>,

    // ─── Nuovi campi ────────────────────────────────────────────────────
    #[serde(default)]
    pub preferenze: HashMap<String, Preferenza>,
    #[serde(default)]
    pub fatti: HashMap<String, Fatto>,
    #[serde(default)]
    pub alias_comandi: HashMap<String, String>,
}

fn memory_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".config/assistente-rs/memory.json")
}

fn now_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Normalizza una frase in una chiave stabile: minuscolo, solo
/// caratteri alphanumerici e spazi singoli.
fn normalizza_chiave(s: &str) -> String {
    let norm: String = s
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .flat_map(|c| c.to_lowercase())
        .collect();
    norm.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Memory {
    pub fn load() -> Self {
        std::fs::read_to_string(memory_path())
            .ok()
            .and_then(|d| serde_json::from_str(&d).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = memory_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    // ─── Radici musicali (invariato) ────────────────────────────────────

    pub fn music_roots(&mut self) -> Option<Vec<PathBuf>> {
        if self.music_roots.is_empty() {
            return None;
        }
        let valide: Vec<PathBuf> = self
            .music_roots
            .iter()
            .filter(|p| p.is_dir())
            .cloned()
            .collect();
        if valide.len() != self.music_roots.len() {
            self.music_roots = valide.clone();
            self.music_roots_updated_at = now_ts();
            let _ = self.save();
        }
        if valide.is_empty() {
            None
        } else {
            Some(valide)
        }
    }

    pub fn store_music_root(&mut self, radice: &Path) -> Result<()> {
        if self.music_roots.iter().any(|r| radice.starts_with(r)) {
            return Ok(());
        }
        self.music_roots.retain(|r| !r.starts_with(radice));
        self.music_roots.push(radice.to_path_buf());
        self.music_roots_updated_at = now_ts();
        self.save()
    }

    pub fn forget_music_roots(&mut self) -> Result<()> {
        self.music_roots.clear();
        self.music_roots_updated_at = now_ts();
        self.save()
    }

    // ─── Cache generica (invariata) ─────────────────────────────────────

    pub fn get_fresh(&mut self, key: &str, max_age_secs: u64) -> Option<&MemoryEntry> {
        let entry = self.entries.get_mut(key)?;
        if now_ts().saturating_sub(entry.updated_at) > max_age_secs {
            return None;
        }
        entry.hits += 1;
        Some(entry)
    }

    pub fn put(&mut self, key: &str, payload: serde_json::Value) {
        self.entries.insert(
            key.to_string(),
            MemoryEntry {
                key: key.to_string(),
                payload,
                updated_at: now_ts(),
                hits: 0,
            },
        );
    }

    pub fn forget(&mut self, key: &str) {
        self.entries.remove(key);
    }

    // ─── Preferenze ─────────────────────────────────────────────────────

    /// Recupera una preferenza. Le preferenze esplicite non scadono mai.
    pub fn pref_get(&mut self, chiave: &str, max_age_secs: u64) -> Option<&Preferenza> {
        let now = now_ts();
        let p = self.preferenze.get_mut(chiave)?;
        if !p.esplicita && now.saturating_sub(p.updated_at) > max_age_secs {
            return None;
        }
        p.hits += 1;
        Some(p)
    }

    pub fn pref_set(&mut self, chiave: &str, valore: serde_json::Value, esplicita: bool) {
        self.preferenze.insert(
            chiave.to_string(),
            Preferenza {
                valore,
                updated_at: now_ts(),
                esplicita,
                hits: 0,
            },
        );
    }

    pub fn pref_forget(&mut self, chiave: &str) {
        self.preferenze.remove(chiave);
    }

    // ─── Fatti ──────────────────────────────────────────────────────────

    pub fn fatto_get(&self, chiave: &str) -> Option<&Fatto> {
        self.fatti.get(chiave)
    }

    /// Registra un fatto. Se il valore è lo stesso, incrementa le conferme.
    /// Se è diverso, aggiorna solo dopo 3 conferme, evitando che un singolo
    /// errore sovrascriva un fatto consolidato.
    pub fn fatto_conferma(&mut self, chiave: &str, valore: serde_json::Value) {
        let f = self.fatti.entry(chiave.to_string()).or_insert(Fatto {
            valore: valore.clone(),
            updated_at: now_ts(),
            conferme: 0,
        });
        if f.valore == valore {
            f.conferme += 1;
        } else {
            f.conferme += 1;
            if f.conferme >= 3 {
                f.valore = valore;
                f.updated_at = now_ts();
                f.conferme = 0;
            }
        }
    }

    pub fn fatto_forget(&mut self, chiave: &str) {
        self.fatti.remove(chiave);
    }

    // ─── Alias comandi ──────────────────────────────────────────────────

    pub fn alias_get(&self, frase: &str) -> Option<&String> {
        self.alias_comandi.get(&normalizza_chiave(frase))
    }

    pub fn alias_set(&mut self, frase: &str, azione: &str) {
        self.alias_comandi
            .insert(normalizza_chiave(frase), azione.to_string());
    }

    pub fn alias_forget(&mut self, frase: &str) {
        self.alias_comandi.remove(&normalizza_chiave(frase));
    }
}

// ─── Funzioni libere (compatibilità con intent.rs) ──────────────────────

pub fn music_roots() -> Option<Vec<PathBuf>> {
    let mut mem = Memory::load();
    mem.music_roots()
}

pub fn store_music_root(radice: &Path) -> Result<()> {
    let mut mem = Memory::load();
    mem.store_music_root(radice)
}

pub fn forget_music_roots() -> Result<()> {
    let mut mem = Memory::load();
    mem.forget_music_roots()
}

// ─── Cache per search_files (invariata) ─────────────────────────────────

fn chiave_files(query: &str) -> String {
    let norm: String = query
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .flat_map(|c| c.to_lowercase())
        .collect();
    format!(
        "files:{}",
        norm.split_whitespace().collect::<Vec<_>>().join(" ")
    )
}

pub fn lookup_files(query: &str, max_age_secs: u64) -> Option<Vec<PathBuf>> {
    let mut mem = Memory::load();
    let key = chiave_files(query);

    let percorsi: Vec<PathBuf> = {
        let entry = mem.get_fresh(&key, max_age_secs)?;
        entry
            .payload
            .as_array()?
            .iter()
            .filter_map(|v| v.as_str().map(PathBuf::from))
            .collect()
    };

    if !percorsi.is_empty() && percorsi.iter().all(|p| p.exists()) {
        let _ = mem.save();
        Some(percorsi)
    } else {
        mem.forget(&key);
        let _ = mem.save();
        None
    }
}

pub fn store_files(query: &str, percorsi: &[PathBuf]) -> Result<()> {
    if percorsi.is_empty() {
        return Ok(());
    }
    let mut mem = Memory::load();
    let key = chiave_files(query);
    let payload = serde_json::json!(percorsi
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect::<Vec<_>>());
    mem.put(&key, payload);
    mem.save()
}

pub fn invalida_percorso(percorso: &Path) -> Result<()> {
    let mut mem = Memory::load();
    let target = percorso.to_string_lossy().to_string();

    let chiavi_da_rimuovere: Vec<String> = mem
        .entries
        .iter()
        .filter(|(_, e)| {
            e.payload
                .as_array()
                .map(|arr| {
                    arr.iter().any(|v| {
                        v.as_str()
                            .map(|s| s == target || s.starts_with(&target))
                            .unwrap_or(false)
                    })
                })
                .unwrap_or(false)
        })
        .map(|(k, _)| k.clone())
        .collect();

    if chiavi_da_rimuovere.is_empty() {
        return Ok(());
    }
    for k in chiavi_da_rimuovere {
        mem.forget(&k);
    }
    mem.save()
}

// ─── Cache per musica (nuovo) ───────────────────────────────────────────

fn chiave_musica(query: &str) -> String {
    format!("musica:{}", normalizza_chiave(query))
}

/// Recupera i brani salvati in precedenza per `query`, validando che
/// esistano ancora tutti. Se anche solo uno è sparito, invalida la cache.
pub fn lookup_musica(query: &str, max_age_secs: u64) -> Option<Vec<PathBuf>> {
    let mut mem = Memory::load();
    let key = chiave_musica(query);

    let brani: Vec<PathBuf> = {
        let entry = mem.get_fresh(&key, max_age_secs)?;
        entry
            .payload
            .as_array()?
            .iter()
            .filter_map(|v| v.as_str().map(PathBuf::from))
            .collect()
    };

    if !brani.is_empty() && brani.iter().all(|p| p.exists()) {
        let _ = mem.save();
        Some(brani)
    } else {
        mem.forget(&key);
        let _ = mem.save();
        None
    }
}

pub fn store_musica(query: &str, brani: &[PathBuf]) -> Result<()> {
    if brani.is_empty() {
        return Ok(());
    }
    let mut mem = Memory::load();
    let key = chiave_musica(query);
    let payload = serde_json::json!(brani
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect::<Vec<_>>());
    mem.put(&key, payload);
    mem.save()
}

pub fn forget_musica(query: &str) -> Result<()> {
    let mut mem = Memory::load();
    mem.forget(&chiave_musica(query));
    mem.save()
}

// ─── Preferenze (funzioni libere) ───────────────────────────────────────

pub fn pref_get(chiave: &str, max_age_secs: u64) -> Option<serde_json::Value> {
    let mut mem = Memory::load();
    let v = mem.pref_get(chiave, max_age_secs)?.valore.clone();
    let _ = mem.save();
    Some(v)
}

pub fn pref_set(chiave: &str, valore: serde_json::Value, esplicita: bool) -> Result<()> {
    let mut mem = Memory::load();
    mem.pref_set(chiave, valore, esplicita);
    mem.save()
}

pub fn pref_forget(chiave: &str) -> Result<()> {
    let mut mem = Memory::load();
    mem.pref_forget(chiave);
    mem.save()
}

// ─── Fatti (funzioni libere) ────────────────────────────────────────────

pub fn fatto_get(chiave: &str) -> Option<serde_json::Value> {
    let mem = Memory::load();
    mem.fatto_get(chiave).map(|f| f.valore.clone())
}

pub fn fatto_conferma(chiave: &str, valore: serde_json::Value) -> Result<()> {
    let mut mem = Memory::load();
    mem.fatto_conferma(chiave, valore);
    mem.save()
}

pub fn fatto_forget(chiave: &str) -> Result<()> {
    let mut mem = Memory::load();
    mem.fatto_forget(chiave);
    mem.save()
}

// ─── Alias comandi (funzioni libere) ────────────────────────────────────

pub fn alias_get(frase: &str) -> Option<String> {
    let mem = Memory::load();
    mem.alias_get(frase).cloned()
}

pub fn alias_set(frase: &str, azione: &str) -> Result<()> {
    let mut mem = Memory::load();
    mem.alias_set(frase, azione);
    mem.save()
}

pub fn alias_forget(frase: &str) -> Result<()> {
    let mut mem = Memory::load();
    mem.alias_forget(frase);
    mem.save()
}
/// Rimuove gli alias che non puntano a un'azione sicura senza parametri
/// (es. "spegni il pc" → shutdown_pc, o "mettimi la musica di X" →
/// open_music_player appresi in passato). Da chiamare all'avvio.
pub fn alias_pulisci(azioni_sicure: &[&str]) -> Result<usize> {
    let mut mem = Memory::load();
    let prima = mem.alias_comandi.len();
    mem.alias_comandi
        .retain(|_, azione| azioni_sicure.contains(&azione.as_str()));
    let rimossi = prima - mem.alias_comandi.len();
    if rimossi > 0 {
        mem.save()?;
    }
    Ok(rimossi)
}

// ─── Fuzzy alias ────────────────────────────────────────────────────────

/// Cerca l'alias più simile a `frase` (normalizzata), con similarità
/// Jaro-Winkler >= `soglia`. Restituisce (frase_originale, azione).
pub fn alias_simile(frase: &str, soglia: f64) -> Option<(String, String)> {
    let mem = Memory::load();
    let norm = normalizza_chiave(frase);
    let mut migliore: Option<(f64, String, String)> = None;
    for (k, v) in &mem.alias_comandi {
        let sim = strsim::jaro_winkler(&norm, k);
        if sim >= soglia
            && migliore.as_ref().map(|(s, _, _)| sim > *s).unwrap_or(true) {
                migliore = Some((sim, k.clone(), v.clone()));
            }
    }
    migliore.map(|(_, k, v)| (k, v))
}
