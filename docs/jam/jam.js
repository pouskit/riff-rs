"use strict";

// Same alphabet and rule as the app (crates/riff-app/src/jam/link.rs, whose tests read this file).
const ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const RULE = new RegExp(`^#([${ALPHABET}]{3})-?([${ALPHABET}]{3})/?$`, "i");

const TEXT = {
  en: {
    title: "Join a Jam on Riff",
    valid: "You are invited to listen together. Code of the Jam:",
    invalid: "This link does not carry a valid Jam code.",
    open: "Open in Riff",
    help: "Nothing happens? Install Riff, then click the link again.",
    install: "Install Riff",
    phone: "Riff runs on Windows; open this link on your computer.",
  },
  fr: {
    title: "Rejoindre un Jam sur Riff",
    valid: "Vous êtes invité à écouter ensemble. Code du Jam\u00a0:",
    invalid: "Ce lien ne contient pas de code de Jam valide.",
    open: "Ouvrir dans Riff",
    help: "Rien ne se passe\u00a0? Installez Riff, puis cliquez de nouveau sur le lien.",
    install: "Installer Riff",
    phone: "Riff fonctionne sous Windows\u00a0: ouvrez ce lien sur votre ordinateur.",
  },
};

const language = /^fr\b/i.test(navigator.language || "") ? "fr" : "en";
const text = TEXT[language];
const element = (id) => document.getElementById(id);

function render() {
  const found = RULE.exec(location.hash);
  const code = found ? `${found[1]}-${found[2]}`.toUpperCase() : "";
  element("message").textContent = code ? text.valid : text.invalid;
  element("code").textContent = code;
  for (const id of ["code", "open", "help"]) {
    element(id).hidden = !code;
  }
  if (code) {
    element("open").href = "riff://jam/" + code;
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
