"use strict";

// Same reading as the app (crates/riff-core/src/services/shared_list.rs, and playlist_link.rs of riff-app, whose
// tests read this file).
const MAX_LINK = 2048;
const MAX_NAME = 80;
const RULE = /^#(1\.([A-Za-z0-9_-]+)\.((?:[A-Za-z0-9_-]{11}){1,150}))\/?$/;
const HIDDEN = /[\p{Cc}\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/gu;
const EDGES = /^\p{White_Space}+|\p{White_Space}+$/gu;

const TEXT = {
  en: {
    title: "A playlist on Riff",
    valid: "Someone shared this playlist with you:",
    invalid: "This link does not carry a valid playlist.",
    one: "1 track",
    many: "{count} tracks",
    open: "Open in Riff",
    help: "Nothing happens? Install Riff, then click the link again.",
    install: "Install Riff",
    phone: "Riff runs on Windows; open this link on your computer.",
  },
  fr: {
    title: "Une playlist sur Riff",
    valid: "Une playlist a été partagée avec vous\u00a0:",
    invalid: "Ce lien ne contient pas de playlist valide.",
    one: "1 titre",
    many: "{count} titres",
    open: "Ouvrir dans Riff",
    help: "Rien ne se passe\u00a0? Installez Riff, puis cliquez de nouveau sur le lien.",
    install: "Installer Riff",
    phone: "Riff fonctionne sous Windows\u00a0: ouvrez ce lien sur votre ordinateur.",
  },
};

const language = /^fr\b/i.test(navigator.language || "") ? "fr" : "en";
const text = TEXT[language];
const element = (id) => document.getElementById(id);

/** Name of a list, "" if it cannot be read or has nothing to show. */
function nameOf(encoded) {
  try {
    const base64 = encoded.replace(/-/g, "+").replace(/_/g, "/");
    const binary = atob(base64);
    // `atob` ignores stray trailing bits, which the app refuses.
    if (btoa(binary).replace(/=+$/, "") !== base64) {
      return "";
    }
    const bytes = Uint8Array.from(binary, (byte) => byte.charCodeAt(0));
    const raw = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
    const kept = raw.replace(HIDDEN, "").replace(EDGES, "");
    return Array.from(kept).slice(0, MAX_NAME).join("").replace(EDGES, "");
  } catch {
    return "";
  }
}

function render() {
  const found = location.href.length <= MAX_LINK ? RULE.exec(location.hash) : null;
  const name = found ? nameOf(found[2]) : "";
  const count = name ? new Set(found[3].match(/.{11}/g)).size : 0;
  element("message").textContent = name ? text.valid : text.invalid;
  element("name").textContent = name;
  element("count").textContent = count === 1 ? text.one : text.many.replace("{count}", count);
  for (const id of ["name", "count", "open", "help"]) {
    element(id).hidden = !name;
  }
  if (name) {
    element("open").href = "riff://playlist/" + found[1];
  } else {
    element("open").removeAttribute("href");
  }
}

document.documentElement.lang = language;
document.title = text.title;
for (const id of ["title", "open", "help", "install", "phone"]) {
  element(id).textContent = text[id];
}
addEventListener("hashchange", render);
render();
