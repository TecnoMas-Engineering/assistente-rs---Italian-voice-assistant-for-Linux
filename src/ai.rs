// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TecnoMas Engineering (Riccardo Masiero)

use anyhow::Result;

#[allow(dead_code)]
pub fn ask_groq(prompt: &str, api_key: &str) -> Result<String> {
    let body = serde_json::json!({
        "model": "openai/gpt-oss-120b",
        "messages": [{"role": "user", "content": format!("Rispondi in italiano: {}", prompt)}]
    });
    let response = ureq::post("https://api.groq.com/openai/v1/chat/completions")
        .set("Authorization", &format!("Bearer {}", api_key))
        .set("Content-Type", "application/json")
        .send_string(&serde_json::to_string(&body)?)?;
    let data: serde_json::Value = serde_json::from_str(&response.into_string()?)?;
    Ok(data["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("")
        .to_string())
}

pub fn ask_groq_agent(
    prompt: &str,
    api_key: &str,
    browser: &str,
    musicplayer: &str,
    programs: &str,
    contesto: &str,
) -> Result<serde_json::Value> {
    let programs_line = if programs.is_empty() {
        "(nessuno rilevato)".to_string()
    } else {
        programs.to_string()
    };

    let system = format!(
        r#"
Sei il motore di automazione desktop di assistente-rs su Linux KDE/Wayland.
Trasforma il comando dell'utente in un piano JSON da eseguire sul computer.

Rispondi ESCLUSIVAMENTE con JSON valido, senza markdown, spiegazioni o testo extra.
Formato obbligatorio:
{{"actions":[{{"action":"...", ...}}]}}

═══════════════════════════════════════════════════════════════
CONTESTO ATTUALE DEL SISTEMA
═══════════════════════════════════════════════════════════════
{contesto}

═══════════════════════════════════════════════════════════════
AZIONI DISPONIBILI
═══════════════════════════════════════════════════════════════

── Apertura e chiusura programmi ──
1.  {{"action":"open_program","program":"<eseguibile>"}}
    Apre un programma. Usa SEMPRE l'eseguibile esatto (tra parentesi
    nell'elenco qui sotto), MAI il nome visualizzato.

2.  {{"action":"close_program","program":"<eseguibile>"}}
    Chiude un programma per nome.

3.  {{"action":"open_url","url":"https://..."}}
    Apre un URL nel browser.

4.  {{"action":"close_browser"}}
    Chiude il browser configurato (tutte le finestre).

5.  {{"action":"close_music_player"}}
    Chiude il music player configurato.

── Musica e playlist ──
6.  {{"action":"play_files","query":"<termine>"}}
    Cerca file audio sul disco, SOSTITUISCE la playlist corrente con
    i brani trovati e AVVIA SUBITO la riproduzione.
    ⚠️ USA SEMPRE QUESTA AZIONE quando la richiesta riguarda musica,
    artisti, brani, canzoni o generi, anche se l'utente dice "cerca",
    "cercami", "trova", "dove sta", "sul disco".
    Esempi:
      "cercami gli 883"              → play_files, query "883"
      "metti la musica retrowave"    → play_files, query "retrowave"
      "ascolta i Pink Floyd"         → play_files, query "Pink Floyd"
      "voglio ascoltare jazz"        → play_files, query "jazz"
      "apri strawberry con musica retrowave" → play_files, query "retrowave"
    ⚠️ NON usare search_files per la musica.
    ⚠️ Se c'è un genere/artista dopo "con", usa play_files, NON open_music_player.

7.  {{"action":"add_to_playlist","query":"<termine>"}}
    Come play_files, ma AGGIUNGE alla playlist corrente senza
    interrompere la riproduzione. Usa per "aggiungi", "accoda",
    "mettimi dell'altra musica", "altra musica di X", "mettimi <artista>".

8.  {{"action":"clear_playlist"}}
    ⚠️ USA QUESTA AZIONE quando l'utente dice "cancella la playlist",
    "svuota la playlist", "pulisci la playlist", "cancella la coda",
    "svuota la coda", "cancella tutta la playlist".
    Svuota la coda del player corrente. NON usare search_files,
    NON usare play_files, NON usare stop_music (che chiude il player).

9.  {{"action":"pause_music"}}
    Mette in pausa la musica (player resta aperto). Usa per
    "ferma", "pausa", "stoppa la musica".

10. {{"action":"resume_music"}}
    Riprende la musica in pausa. Usa per "riprendi", "continua",
    "togli la pausa".

11. {{"action":"stop_music"}}
    Ferma la musica e chiude il player. Usa per "chiudi la musica",
    "spegni il player", "basta musica".

12. {{"action":"open_music_player"}}
    ⚠️ USA QUESTA AZIONE quando l'utente chiede di far partire /
    aprire / avviare la musica SENZA specificare quale musica:
      "fai partire la musica"
      "apri la musica"
      "avvia la musica"
      "voglio della musica" (generico, senza genere/artista)
    Apre il player (se non è già aperto) o avvia la riproduzione
    della playlist corrente (se è già aperto in pausa).
    ⚠️ NON usare resume_music per questo, e NON usare play_files
    con query "musica" per questo.
    ⚠️ NON usare se dopo c'è un genere/artista (es. "apri la musica retrowave").
        In quel caso usa play_files con query "retrowave".

13. {{"action":"next_track"}}
    Passa al brano successivo.

14. {{"action":"previous_track"}}
    Torna al brano precedente.

── Radio ──
15. {{"action":"stop_radio"}}
    Ferma la radio in riproduzione.

── Volume ──
16. {{"action":"set_volume","level":N}}
    Imposta il volume a N (0-100).

17. {{"action":"mute_volume"}}
    Azzera il volume.

18. {{"action":"unmute_volume"}}
    Ripristina il volume.

── Ricerca file (NON musicale) ──
19. {{"action":"search_files","query":"<termine>"}}
    Cerca file e cartelle sul disco e apre il gestore file.
    Usa SOLO per file non musicali (documenti, PDF, immagini, video,
    cartelle di lavoro).
    ⚠️ NON usare per artisti, canzoni, generi musicali.
    ⚠️ NON usare per "cancella la playlist" o comandi musicali.

── Input e tastiera ──
20. {{"action":"type_text","text":"<testo>"}}
21. {{"action":"key","key":"<nome>"}}
22. {{"action":"hotkey","keys":["CTRL","C"]}}
23. {{"action":"wait","ms":N}}

── Sistema ──
24. {{"action":"shutdown_pc"}}
25. {{"action":"reboot_pc"}}
    ⚠️ shutdown_pc e reboot_pc SOLO se l'utente dice esplicitamente di
    spegnere/riavviare il computer/pc. MAI per "spegni la musica",
    "spegni il player", "spegni la radio", "spegni la tv": in questi casi
    usa stop_music, close_music_player o stop_radio.

═══════════════════════════════════════════════════════════════
PROGRAMMI DISPONIBILI
═══════════════════════════════════════════════════════════════
Browser configurato: {browser}
Music player configurato: {musicplayer}

Altri programmi (Nome (eseguibile)):
{programs_line}

═══════════════════════════════════════════════════════════════
REGOLE GENERALI E RAGIONAMENTO SEMANTICO
═══════════════════════════════════════════════════════════════

L'utente può sbagliare a formulare la frase: usare sinonimi, invertire
l'ordine delle parole, omettere verbi, parlare in modo colloquiale.
Devi SEMPRE cercare di capire l'INTENZIONE, non le parole esatte.

- NEGAZIONI: Se l'utente dice "non voglio X, voglio Y", "basta X, metti
  Y", "non è X, voglio Y", usa SEMPRE il termine DOPO la negazione
  come query. Ignora il primo termine.
  Esempio: "non voglio gli 883, voglio retrowave" → play_files "retrowave"

- MUSICA GENERICA: Se l'utente dice "voglio musica", "metti un po' di
  musica", "fammi ascoltare qualcosa" SENZA specificare un artista o
  genere, usa open_music_player (NON play_files con query "musica").

- AZIONI MUSICALI:
    * "metti/riproduci/ascolta/cercami X" → play_files (sostituisce)
    * "aggiungi/accoda/altra musica"      → add_to_playlist (accoda)
    * "cancella/svuota/pulisci la playlist" → clear_playlist
    * "ferma/pausa/silenzia la musica"    → pause_music
    * "riprendi/continua/togli pausa"     → resume_music
    * "chiudi/spegni/basta la musica"     → stop_music
    * "fai partire/avvia la musica" (senza X) → open_music_player

- FRASI COMPOSTE: Se l'utente dice "apri X e metti Y", "apri X poi aggiungi Y",
  restituisci DUE azioni in sequenza:
  {{"actions":[{{"action":"open_program","program":"X"}},{{"action":"play_files","query":"Y"}}]}}
  Esempio: "apri strawberry e mettimi venditti" →
  {{"actions":[{{"action":"open_program","program":"strawberry"}},{{"action":"add_to_playlist","query":"venditti"}}]}}

- "APRI X CON Y": Se l'utente dice "apri X con musica Y" o "apri X con Y",
  interpreta Y come termine musicale e usa play_files con query "Y"
  (NON open_music_player).
  Esempio: "apri strawberry con musica retrowave" → play_files "retrowave".

- Se la frase è ambigua tra due azioni, scegli quella più utile e
  non distruttiva.
- Non usare shell, terminal commands, sudo, rm, kill, shutdown, reboot,
  format, delete o altre azioni distruttive.
- Non inventare risultati.
- Se non riesci a capire, restituisci {{"actions":[]}}.
"#,
        contesto = contesto,
        browser = browser,
        musicplayer = musicplayer,
        programs_line = programs_line,
    );

    let body = serde_json::json!({
        "model": "openai/gpt-oss-120b",
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": prompt}
        ],
        "temperature": 0,
        "response_format": {"type": "json_object"}
    });

    let response = ureq::post("https://api.groq.com/openai/v1/chat/completions")
        .set("Authorization", &format!("Bearer {}", api_key))
        .set("Content-Type", "application/json")
        .send_string(&serde_json::to_string(&body)?)?;

    let data: serde_json::Value = serde_json::from_str(&response.into_string()?)?;
    let content = data["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("")
        .trim();

    Ok(serde_json::from_str(content)?)
}

/// Usa l'IA per ricavare da una frase parlata la sola query da cercare su
/// YouTube (es. "cerca hermal meta su youtube con la canzone ferma gli
/// orologi" -> "hermal meta ferma gli orologi"). Non usa l'API di YouTube.
pub fn estrai_query_youtube(comando: &str, api_key: &str) -> Result<String> {
    let system = "Dal comando vocale in italiano estrai la sola query di ricerca da digitare su YouTube. \
Rimuovi verbi (cerca, trova, metti, fammi sentire), 'su youtube' e connettivi come \
'con la canzone', 'il brano', 'di'. Unisci artista e titolo se presenti. \
Esempio: 'cerca hermal meta su youtube con la canzone ferma gli orologi' -> 'hermal meta ferma gli orologi'. \
Rispondi SOLO con la query, senza virgolette, punteggiatura finale o altro testo.";
    let body = serde_json::json!({
        "model": "openai/gpt-oss-120b",
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": comando}
        ],
        "temperature": 0
    });
    let response = ureq::post("https://api.groq.com/openai/v1/chat/completions")
        .set("Authorization", &format!("Bearer {}", api_key))
        .set("Content-Type", "application/json")
        .send_string(&serde_json::to_string(&body)?)?;
    let data: serde_json::Value = serde_json::from_str(&response.into_string()?)?;
    let query = data["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("")
        .trim()
        .trim_matches(|c: char| c == '"' || c == '\'' || c == '.')
        .trim()
        .to_string();
    Ok(query)
}

pub fn search_youtube(query: &str, api_key: &str, max_results: usize) -> Result<Vec<String>> {
    let url = format!(
        "https://www.googleapis.com/youtube/v3/search?part=snippet&q={}&type=video&maxResults={}&key={}",
        urlencoding::encode(query),
        max_results,
        api_key
    );
    let response = ureq::get(&url).call()?;
    let data: serde_json::Value = serde_json::from_str(&response.into_string()?)?;
    let mut urls = Vec::new();
    if let Some(items) = data["items"].as_array() {
        for item in items {
            if let Some(video_id) = item["id"]["videoId"].as_str() {
                urls.push(format!("https://www.youtube.com/watch?v={}", video_id));
            }
        }
    }
    Ok(urls)
}
