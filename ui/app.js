"use strict";

// ---------- puente con la app (Tauri) ----------
const T = window.__TAURI__;
const invoke = (cmd, args) => T.core.invoke(cmd, args);
const listen = (ev, cb) => T.event.listen(ev, cb);
const fileSrc = (p) => T.core.convertFileSrc(p);

// ---------- estado ----------
const S = {
  photos: [],          // fotos de la vista actual, de la más nueva a la más antigua
  shown: [],           // tras aplicar la búsqueda
  view: { kind: "fotos" },
  volumes: [],
  dismissed: new Set(),
  viewerIndex: -1,
  selected: new Set(),  // ids de fotos seleccionadas
  sortBy: (() => { try { return localStorage.getItem("ordenar") || "fecha"; } catch { return "fecha"; } })(),
  places: { albums: [], members: [], suggestions: [] },
  albumOf: new Map(),   // foto -> álbum
  folderSel: new Set(), // "volId|carpeta" marcadas en la vista Carpetas
};

const $ = (id) => document.getElementById(id);
const el = (tag, attrs = {}, ...kids) => {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === "class") e.className = v;
    else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (v !== false && v != null) e.setAttribute(k, v === true ? "" : v);
  }
  for (const k of kids.flat()) if (k != null) e.append(k);
  return e;
};
const icon = (d) => {
  const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  s.setAttribute("viewBox", "0 0 24 24");
  const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
  p.setAttribute("d", d);
  s.append(p);
  return s;
};
const ICON = {
  pin: "M12 2a7 7 0 0 0-7 7c0 5.3 7 13 7 13s7-7.7 7-13a7 7 0 0 0-7-7zm0 9.5a2.5 2.5 0 1 1 0-5 2.5 2.5 0 0 1 0 5z",
  usb: "M15 7v4h1v2h-3V5h2l-3-4-3 4h2v8H8v-2.1A2 2 0 1 0 6 11v2a2 2 0 0 0 2 2h3v3.1a2.5 2.5 0 1 0 2 0V15h3a2 2 0 0 0 2-2v-2h1V7z",
  disk: "M20 13H4c-.6 0-1 .4-1 1v6c0 .6.4 1 1 1h16c.6 0 1-.4 1-1v-6c0-.6-.4-1-1-1zM7 19a2 2 0 1 1 0-4 2 2 0 0 1 0 4zM20 3H4c-.6 0-1 .4-1 1v6c0 .6.4 1 1 1h16c.6 0 1-.4 1-1V4c0-.6-.4-1-1-1zM7 9a2 2 0 1 1 0-4 2 2 0 0 1 0 4z",
  off: "M19 13H5v-2h14v2z",
  play: "M8 5v14l11-7z",
  photo: "M21 19V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v14c0 1.1.9 2 2 2h14a2 2 0 0 0 2-2zM8.5 13.5l2.5 3 3.5-4.5 4.5 6H5l3.5-4.5z",
  folder: "M10 4H4a2 2 0 0 0-2 2v12c0 1.1.9 2 2 2h16a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-8l-2-2z",
};

// ---------- fechas en español ----------
const MESES = ["enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre", "octubre", "noviembre", "diciembre"];
const fmtDay = new Intl.DateTimeFormat("es-ES", { weekday: "short", day: "numeric", month: "short", year: "numeric" });
const fmtFull = new Intl.DateTimeFormat("es-ES", { weekday: "long", day: "numeric", month: "long", year: "numeric", hour: "2-digit", minute: "2-digit" });
const parseDate = (s) => (s ? new Date(s) : null); // "YYYY-MM-DDTHH:MM:SS" = hora local
const ymd = (s) => (s || "").slice(0, 10);
const cap = (s) => s.charAt(0).toUpperCase() + s.slice(1);

function sourceLabel(p) {
  switch (p.date_source) {
    case "exif": return "Fecha de la cámara";
    case "manual": return "Fecha corregida por ti (solo en el catálogo)";
    case "filename": return "Fecha aproximada, deducida del nombre del archivo";
    default: return "Fecha aproximada, tomada de la fecha del archivo";
  }
}

// ---------- utilidades ----------
let toastTimer;
function toast(msg, ms = 4000) {
  const t = $("toast");
  t.textContent = msg;
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), ms);
}
async function safe(fn) {
  try { return await fn(); } catch (e) { toast(String(e)); }
}

// ---------- carga de datos ----------
async function loadOverview() {
  const o = await invoke("overview");
  S.volumes = o.volumes;
  renderDrives();
  setScanning(o.scanning);
  return o;
}

async function loadPhotos() {
  if (S.view.kind === "revisar") {
    S.review = await invoke("review");
    S.reviewTab ??= "duplicadas";
    S.shown = S.reviewTab === "duplicadas" ? S.review.duplicates.map((g) => g.photo) : S.review.blurry;
    return renderView();
  }
  const k = S.view.kind;
  if (k === "lugares" || k === "album" || S.sortBy === "lugar") {
    S.places = await invoke("places");
    S.albumOf = new Map(S.places.members.map(([a, p]) => [p, a]));
  }
  if (k === "lugares" || k === "carpetas" || k === "personas") {
    if (k === "carpetas") S.folders = await invoke("folders");
    S.photos = [];
    S.shown = [];
    return renderView();
  }
  if (k === "album") {
    const all = await invoke("timeline", { volumeId: null });
    const ids = new Set(S.places.members.filter(([a]) => a === S.view.id).map(([, p]) => p));
    const sug = new Set(S.places.suggestions.filter(([a]) => a === S.view.id).map(([, p]) => p));
    S.photos = all.filter((p) => ids.has(p.id));
    S.albumSuggestions = all.filter((p) => sug.has(p.id));
  } else if (k === "carpetas-sel") {
    S.photos = await invoke("timeline_folders", { folders: S.view.folders });
  } else {
    S.photos = await invoke("timeline", { volumeId: k === "unidad" ? S.view.id : null });
  }
  applySearch();
}

// ---------- búsqueda ----------
function normalize(s) {
  return s.toLowerCase().normalize("NFD").replace(/[̀-ͯ]/g, "");
}
function matches(p, tokens) {
  const d = parseDate(p.date);
  const hay = normalize([
    p.name,
    d ? `${d.getDate()} ${MESES[d.getMonth()]} ${d.getFullYear()}` : "",
    ymd(p.date),
    d ? `${String(d.getDate()).padStart(2, "0")}/${String(d.getMonth() + 1).padStart(2, "0")}/${d.getFullYear()}` : "",
    p.place || "",
  ].join(" "));
  return tokens.every((t) => hay.includes(t));
}
function applySearch() {
  const q = normalize($("search").value.trim());
  const tokens = q.split(/\s+/).filter((t) => t && t !== "de");
  S.shown = tokens.length ? S.photos.filter((p) => matches(p, tokens)) : S.photos;
  renderView();
}

// ---------- barra lateral ----------
function renderDrives() {
  const box = $("drives");
  box.replaceChildren();
  if (!S.volumes.length) {
    box.append(el("div", { class: "nav-title", style: "text-transform:none;letter-spacing:0;font-weight:400" }, "Aún no has añadido ninguna."));
  }
  for (const v of S.volumes) {
    const active = S.view.kind === "unidad" && S.view.id === v.id;
    box.append(el("button", {
      class: `nav${active ? " active" : ""}${v.connected ? "" : " offline"}`,
      title: v.connected ? v.mount_root : "Unidad desconectada",
      onclick: () => go({ kind: "unidad", id: v.id }),
    },
      icon(v.removable ? ICON.usb : ICON.disk),
      el("span", { class: "grow" },
        el("span", {}, v.label),
        el("span", { class: "sub" }, v.connected ? `${v.photo_count} fotos · ${v.mount_root}` : "Unidad desconectada")),
    ));
  }
  document.querySelectorAll(".nav[data-view]").forEach((b) =>
    b.classList.toggle("active", b.dataset.view === S.view.kind));
}

async function go(view) {
  S.view = view;
  S.selected.clear();
  updateSelection();
  $("search").value = "";
  renderDrives();
  $("main").scrollTop = 0;
  await safe(loadPhotos);
}

// ---------- vistas ----------
function renderView() {
  const v = $("view");
  v.replaceChildren();
  v.classList.toggle("selecting", S.selected.size > 0);
  if (S.view.kind === "lugares") return renderAlbums(v);
  if (S.view.kind === "album") return renderAlbum(v);
  if (S.view.kind === "carpetas") return renderFolders(v);
  if (S.view.kind === "personas") return v.append(soon("Personas", "M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zm0 2c-2.7 0-8 1.3-8 4v2h16v-2c0-2.7-5.3-4-8-4z",
    "Aquí podrás activar la agrupación por caras. Se hará en tu ordenador, sin internet, y las fotos no se duplican: es solo otra forma de verlas."));

  if (S.view.kind === "revisar") return renderReview(v);

  if (S.view.kind === "unidad") {
    const vol = S.volumes.find((x) => x.id === S.view.id);
    if (vol) {
      v.append(el("div", { class: "section-head" },
        el("h1", {}, vol.label),
        el("span", { class: vol.connected ? "muted" : "approx" }, vol.connected ? vol.mount_root : "Unidad desconectada"),
        vol.connected ? el("button", { class: "btn", onclick: () => safe(() => invoke("rescan_volume", { volumeId: vol.id }).then(() => setScanning(true))) }, "Buscar cambios") : null,
        el("button", { class: "btn ghost", onclick: () => removeVolume(vol) }, "Quitar del catálogo"),
      ));
    }
  }
  if (S.view.kind === "carpetas-sel") {
    v.append(el("div", { class: "section-head" },
      el("button", { class: "btn ghost", onclick: () => go({ kind: "carpetas" }) }, "← Carpetas"),
      el("h1", {}, S.view.title),
      S.photos.length ? groupDelete(S.photos.map((p) => p.id), "Eliminar toda la carpeta") : null));
  }
  if (S.photos.length) v.append(sortBar());

  if (!S.photos.length && S.view.kind === "fotos") {
    return v.append(el("div", { class: "empty" },
      bigIcon(ICON.photo),
      el("h2", {}, "Tus fotos, sin moverlas de su sitio"),
      el("p", {}, "Elige una carpeta, un pendrive o un disco externo. App Fotos solo lee tus fotos: no las mueve, no las copia y no las cambia."),
      el("button", { class: "btn primary", onclick: pickFolder }, "Añadir carpeta o unidad"),
    ));
  }
  if (!S.shown.length) {
    return v.append(el("div", { class: "empty" }, el("h2", {}, "No hay resultados"),
      el("p", {}, $("search").value ? "Prueba con otro nombre, un año (2025) o un mes (agosto 2025)." : "Esta unidad todavía no tiene fotos en el catálogo.")));
  }

  if (S.sortBy === "lugar") renderByPlace(v);
  else renderByDate(v);
}

function sortBar() {
  const b = (id, label) => el("button", {
    class: `seg${S.sortBy === id ? " on" : ""}`,
    onclick: () => { S.sortBy = id; try { localStorage.setItem("ordenar", id); } catch {} loadPhotos(); },
  }, label);
  return el("div", { class: "sortbar" }, el("span", { class: "muted" }, "Ordenar por"), b("fecha", "Fecha"), b("lugar", "Lugar"),
    el("span", { class: "grow" }),
    el("button", { class: "btn small", onclick: () => {
      const all = S.shown.map((p) => p.id);
      const every = all.every((id) => S.selected.has(id));
      all.forEach((id) => (every ? S.selected.delete(id) : S.selected.add(id)));
      updateSelection();
    } }, icon("M18 7l-1.4-1.4-6.3 6.3 1.4 1.4L18 7zm4.2-1.4L11.7 16.2 7.5 12l-1.4 1.4 5.6 5.6 12-12-1.4-1.4zM.4 13.4 6 19l1.4-1.4L1.8 12 .4 13.4z"),
      `Seleccionar todo (${S.shown.length})`));
}

/// Botón para eliminar de una vez todas las fotos de un grupo (pide confirmación).
function groupDelete(ids, label) {
  return el("button", {
    class: "gdelete", title: `${label} (${ids.length} foto${ids.length === 1 ? "" : "s"})`,
    onclick: (e) => { e.preventDefault(); e.stopPropagation(); deleteSmart(ids); },
  }, icon("M6 19a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2V7H6v12zM19 4h-3.5l-1-1h-5l-1 1H5v2h14V4z"), label);
}

/// En una vista de carpetas solo se eliminan las copias de esas carpetas;
/// en el resto, todas las copias de las fotos.
async function deleteSmart(photoIds) {
  if (S.view.kind === "carpetas-sel") {
    const fileIds = await invoke("folder_file_ids", { folders: S.view.folders, photoIds });
    return deleteFlow([], fileIds, photoIds.length);
  }
  return deleteFlow(photoIds, []);
}

/// Círculo para seleccionar de una vez todas las fotos de un grupo (día, mes, lugar).
function groupCheck(ids, title) {
  const b = el("button", {
    class: "gcheck", title, "aria-label": title,
    onclick: (e) => {
      e.preventDefault(); e.stopPropagation();
      const every = ids.every((id) => S.selected.has(id));
      ids.forEach((id) => (every ? S.selected.delete(id) : S.selected.add(id)));
      updateSelection();
    },
  }, icon("M9 16.2 4.8 12l-1.4 1.4L9 19 21 7l-1.4-1.4z"));
  b._ids = ids;
  b.classList.toggle("on", ids.length > 0 && ids.every((id) => S.selected.has(id)));
  return b;
}

/// Agrupa por mes y día. `onDay(dayKey, photosOfDay)` puede añadir botones al título del día.
function renderByDate(v, onDay) {
  let month = null, day = null, grid = null, monthEl = null, count = null, n = 0, h3 = null;
  const mKeyOf = (x) => { const dx = parseDate(x.date); return dx ? `${dx.getFullYear()}-${dx.getMonth()}` : "sin"; };
  const byMonth = new Map(), byDay = new Map();
  for (const x of S.shown) {
    const mk = mKeyOf(x), dk = ymd(x.date) || "sin";
    if (!byMonth.has(mk)) byMonth.set(mk, []);
    if (!byDay.has(dk)) byDay.set(dk, []);
    byMonth.get(mk).push(x.id);
    byDay.get(dk).push(x.id);
  }
  S.shown.forEach((p, i) => {
    const d = parseDate(p.date);
    const mKey = d ? `${d.getFullYear()}-${d.getMonth()}` : "sin";
    const dKey = ymd(p.date) || "sin";
    if (mKey !== month) {
      month = mKey;
      const mIds = byMonth.get(mKey);
      monthEl = el("section", { class: "month" },
        el("h2", {}, groupCheck(mIds, "Seleccionar todo el mes"), d ? `${cap(MESES[d.getMonth()])} de ${d.getFullYear()}` : "Sin fecha",
          groupDelete(mIds, "Eliminar mes")));
      v.append(monthEl);
      day = null;
    }
    if (dKey !== day) {
      day = dKey;
      n = 0;
      count = el("span", { class: "count" });
      grid = el("div", { class: "grid" });
      const dIds = byDay.get(dKey);
      h3 = el("h3", {}, groupCheck(dIds, "Seleccionar todo el día"), d ? cap(fmtDay.format(d)) : "", count, groupDelete(dIds, "Eliminar día"));
      if (onDay) onDay(h3, dKey);
      monthEl.append(el("div", { class: "day" }, h3, grid));
    }
    n++;
    count.textContent = n > 1 ? `· ${n}` : "";
    grid.append(tile(p, i));
  });
}

// ---------- ordenar por lugar ----------
function renderByPlace(v) {
  const order = new Map(S.places.albums.map((a, i) => [a.id, i]));
  const groups = new Map();
  for (const p of S.shown) {
    const a = S.albumOf.get(p.id);
    const key = a != null && order.has(a) ? a : "sin";
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(p);
  }
  const keys = [...groups.keys()].sort((x, y) => (x === "sin") - (y === "sin") || order.get(x) - order.get(y));
  // El visor recorre las fotos en el mismo orden en que se ven.
  S.shown = keys.flatMap((k) => groups.get(k));
  let i = 0;
  for (const k of keys) {
    const album = S.places.albums.find((a) => a.id === k);
    const grid = el("div", { class: "grid" });
    for (const p of groups.get(k)) grid.append(tile(p, i++));
    v.append(el("section", { class: "month" },
      el("h2", { class: "place-head" }, groupCheck(groups.get(k).map((x) => x.id), "Seleccionar todo este lugar"),
        album ? el("a", { href: "#", onclick: (e) => { e.preventDefault(); go({ kind: "album", id: album.id }); } }, album.name)
              : "Sin lugar",
        el("span", { class: "count" }, ` · ${groups.get(k).length}`),
        groupDelete(groups.get(k).map((x) => x.id), "Eliminar todas")),
      album ? null : el("p", { class: "hint" }, "Fotos sin GPS: no se les inventa un lugar."),
      grid));
  }
}

// ---------- lugares: álbumes virtuales ----------
function renderAlbums(v) {
  const A = S.places.albums;
  v.append(el("div", { class: "section-head" }, el("h1", {}, "Lugares")),
    el("p", { class: "muted" }, "Álbumes creados con el GPS de tus fotos y una base de lugares sin conexión. Son solo una forma de verlas: las fotos no se mueven ni se copian."));
  if (!A.length) return v.append(el("div", { class: "empty" }, bigIcon(ICON.pin), el("h2", {}, "Aún no hay lugares"),
    el("p", {}, "Cuando añadas fotos con ubicación GPS aparecerán aquí agrupadas por viaje.")));
  const sugCount = new Map();
  for (const [a] of S.places.suggestions) sugCount.set(a, (sugCount.get(a) || 0) + 1);
  v.append(el("div", { class: "cards" }, A.map((a) => el("button", { class: "card", onclick: () => go({ kind: "album", id: a.id }) },
    el("div", { class: "cover" }, a.cover ? el("img", { src: fileSrc(a.cover), loading: "lazy", alt: "", class: a.cover_rotation ? `rot${a.cover_rotation}` : false }) : bigIcon(ICON.pin)),
    el("div", { class: "card-title" }, a.name),
    el("div", { class: "card-sub" }, `${a.count} foto${a.count === 1 ? "" : "s"}`,
      sugCount.get(a.id) ? el("span", { class: "pill" }, `${sugCount.get(a.id)} sugerida${sugCount.get(a.id) > 1 ? "s" : ""}`) : null)))));
}

function renderAlbum(v) {
  const a = S.places.albums.find((x) => x.id === S.view.id);
  if (!a) return v.append(el("p", { class: "muted" }, "Este álbum ya no existe."), el("button", { class: "btn", onclick: () => go({ kind: "lugares" }) }, "Volver a Lugares"));
  v.append(el("div", { class: "section-head" },
    el("button", { class: "btn ghost", onclick: () => go({ kind: "lugares" }) }, "← Lugares"),
    el("h1", {}, a.name),
    el("button", { class: "btn", onclick: () => renameAlbum(a) }, "Renombrar"),
    el("button", { class: "btn", onclick: () => mergeAlbum(a) }, "Unir con otro…")));
  v.append(el("p", { class: "hint" }, "Para dividir el álbum, pulsa «Dividir aquí» junto al día donde empieza la segunda parte."));

  if (S.albumSuggestions?.length) {
    const box = el("div", { class: "suggest" },
      el("div", {}, el("strong", {}, S.albumSuggestions.length === 1 ? "¿Esta foto es de este viaje?" : `¿Estas ${S.albumSuggestions.length} fotos son de este viaje?`),
        el("div", { class: "hint" }, S.albumSuggestions.length === 1
          ? "No tiene GPS, pero se tomó entre dos fotos de este lugar. Solo se añade si tú lo confirmas."
          : "No tienen GPS, pero se tomaron entre dos fotos de este lugar. Solo se añaden si tú lo confirmas.")));
    const grid = el("div", { class: "grid" });
    for (const p of S.albumSuggestions) {
      const t = tile(p, -1);
      grid.append(el("div", { class: "blur-item" }, t, el("div", { style: "display:flex;gap:6px" },
        el("button", { class: "btn small primary", onclick: () => safe(() => answer(a.id, p.id, true)) }, "Añadir"),
        el("button", { class: "btn small ghost", onclick: () => safe(() => answer(a.id, p.id, false)) }, "No"))));
    }
    box.append(grid);
    v.append(box);
  }
  if (!S.shown.length) return;
  const days = new Set(S.shown.map((p) => ymd(p.date)));
  const lastDay = [...days].sort()[0];
  renderByDate(v, (h3, dKey) => {
    if (dKey === lastDay) return; // el primer día no se puede dividir
    h3.append(el("button", { class: "btn small ghost", onclick: () => splitAt(a, dKey) }, "Dividir aquí"));
  });
}

async function answer(albumId, photoId, accept) {
  await invoke("answer_suggestion", { albumId, photoId, accept });
  await loadPhotos();
  toast(accept ? "Añadida al álbum. Su ubicación no se inventa: sigue sin GPS." : "De acuerdo, no se volverá a sugerir.");
}

async function renameAlbum(a) {
  const name = await promptDialog("Renombrar álbum", a.name, "Déjalo vacío para volver al nombre automático.");
  if (name === null) return;
  await safe(async () => { await invoke("rename_album", { albumId: a.id, name }); await loadPhotos(); });
}

async function mergeAlbum(a) {
  const others = S.places.albums.filter((x) => x.id !== a.id);
  if (!others.length) return toast("No hay otros álbumes con los que unir.");
  // Los más cercanos en fecha, primero.
  const t = (x) => Math.abs(new Date(x.start) - new Date(a.start));
  others.sort((x, y) => t(x) - t(y));
  const sel = el("select", { class: "input" }, others.map((o) => el("option", { value: o.id }, `${o.name} (${o.count})`)));
  const ok = await confirmDialog(`Unir con «${a.name}»`, [["Elige el álbum que quieres unir a este. Las fotos no se mueven: solo cambia el álbum en el catálogo."]], "Unir", sel, false);
  if (!ok) return;
  await safe(async () => { await invoke("merge_albums", { into: a.id, from: Number(sel.value) }); await loadPhotos(); toast("Álbumes unidos."); });
}

async function splitAt(a, dKey) {
  const firstOfDay = S.shown.filter((p) => ymd(p.date) === dKey).sort((x, y) => (x.date < y.date ? -1 : 1))[0];
  const d = parseDate(firstOfDay.date);
  const ok = await confirmDialog("Dividir álbum", [[`Las fotos desde el ${fmtDay.format(d)} pasarán a un álbum nuevo. Las fotos no se mueven: solo cambia el catálogo.`]], "Dividir", null, false);
  if (!ok) return;
  await safe(async () => {
    const id = await invoke("split_album", { albumId: a.id, fromPhotoId: firstOfDay.id });
    await loadPhotos();
    toast("Álbum dividido.");
  });
}

// ---------- carpetas ----------
function renderFolders(v) {
  const F = S.folders || [];
  const key = (f) => `${f.volume_id}|${f.folder}`;
  const selCount = () => [...S.folderSel].filter((k) => F.some((f) => key(f) === k)).length;
  const btnView = el("button", { class: "btn primary", onclick: () => openFolders(F.filter((f) => S.folderSel.has(key(f)))) });
  const refresh = () => {
    const n = selCount();
    btnView.disabled = n === 0;
    btnView.textContent = n > 1 ? `Ver las ${n} carpetas juntas` : n === 1 ? "Ver la carpeta" : "Marca una o varias carpetas";
  };
  v.append(el("div", { class: "section-head" }, el("h1", {}, "Carpetas"), btnView),
    el("p", { class: "muted" }, "Marca varias carpetas (por ejemplo Cámara y WhatsApp) para verlas juntas, ordenadas por fecha o por lugar."));
  if (!F.length) return v.append(el("p", { class: "muted" }, "Aún no hay carpetas. Pulsa «Añadir carpeta o unidad»."));
  let vol = null;
  for (const f of F) {
    if (f.volume_label !== vol) {
      vol = f.volume_label;
      v.append(el("h2", { class: "vol-head" }, f.volume_label, f.connected ? null : el("span", { class: "approx" }, " · Unidad desconectada")));
    }
    const cb = el("input", { type: "checkbox", checked: S.folderSel.has(key(f)) });
    cb.addEventListener("change", () => { if (cb.checked) S.folderSel.add(key(f)); else S.folderSel.delete(key(f)); refresh(); });
    v.append(el("label", { class: "folder-row" }, cb,
      el("div", { class: "fthumb" }, f.cover ? el("img", { src: fileSrc(f.cover), loading: "lazy", alt: "" }) : icon(ICON.folder)),
      el("div", { class: "grow" },
        el("div", { class: "fname" }, f.folder.split("/").pop() || f.volume_label),
        el("div", { class: "fpath" }, f.full_path)),
      el("span", { class: "muted" }, `${f.count} foto${f.count === 1 ? "" : "s"}`),
      el("button", { class: "btn small ghost", onclick: (e) => { e.preventDefault(); openFolders([f]); } }, "Abrir"),
      el("button", { class: "gdelete", disabled: !f.connected, title: "Eliminar todas las fotos de esta carpeta",
        onclick: async (e) => {
          e.preventDefault();
          const ids = await invoke("folder_file_ids", { folders: [[f.volume_id, f.folder]], photoIds: null });
          if (await deleteFlow([], ids, f.count)) { S.folders = await invoke("folders"); renderView(); }
        } }, icon("M6 19a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2V7H6v12zM19 4h-3.5l-1-1h-5l-1 1H5v2h14V4z"), "Eliminar carpeta")));
  }
  refresh();
}

function openFolders(list) {
  if (!list.length) return;
  const names = list.map((f) => f.folder.split("/").pop() || f.volume_label);
  go({ kind: "carpetas-sel", folders: list.map((f) => [f.volume_id, f.folder]), title: names.join(" + ") });
}

// ---------- revisar: la app solo señala, nunca borra ----------
function renderReview(v) {
  const R = S.review || { duplicates: [], blurry: [] };
  const tab = (id, label, n) => el("button", {
    class: `btn small${S.reviewTab === id ? " primary" : ""}`,
    onclick: () => { S.reviewTab = id; loadPhotos(); },
  }, `${label} (${n})`);
  v.append(
    el("div", { class: "section-head" }, el("h1", {}, "Revisar")),
    el("p", { class: "muted" }, "Aquí tienes las copias repetidas y las fotos que parecen borrosas. Nada se borra solo: si quieres eliminar alguna, selecciónala o usa «Eliminar esta copia», y la app te pedirá confirmación antes de enviarla a la Papelera."),
    el("div", { style: "display:flex;gap:8px;margin:12px 0 4px" },
      tab("duplicadas", "Duplicadas", R.duplicates.length),
      tab("borrosas", "Borrosas", R.blurry.length)),
  );
  if (S.reviewTab === "duplicadas") {
    if (!R.duplicates.length) return v.append(el("p", { class: "muted", style: "margin-top:24px" }, "No hay fotos repetidas."));
    R.duplicates.forEach((g, i) => {
      v.append(el("div", { class: "review-row" },
        tile(g.photo, i),
        el("div", { class: "grow" },
          el("div", {}, el("strong", {}, `${g.locations.length} copias idénticas`), " · ",
            el("span", { class: "muted" }, g.photo.date ? cap(fmtDay.format(parseDate(g.photo.date))) : "")),
          ...g.locations.map((l) => locBox(l, true)))));
    });
  } else {
    if (!R.blurry.length) return v.append(el("p", { class: "muted", style: "margin-top:24px" }, "No hay fotos borrosas."));
    v.append(el("p", { class: "hint" }, "Detectadas automáticamente: puede equivocarse con fotos de cielo, niebla o fondos lisos."));
    const grid = el("div", { class: "grid" });
    R.blurry.forEach((p, i) => {
      const t = tile(p, i);
      const wrap = el("div", { class: "blur-item" }, t,
        el("button", { class: "btn small ghost", title: "Quitar de esta lista",
          onclick: () => safe(async () => { await invoke("mark_review_ok", { photoId: p.id }); await loadPhotos(); toast("Quitada de la lista. La foto no se ha tocado."); }) },
          "Está bien"));
      grid.append(wrap);
    });
    v.append(grid);
  }
}

function locBox(l, canDeleteCopy) {
  return el("div", { class: "loc" },
    el("div", { class: `state${l.connected ? "" : " off"}` }, l.connected ? l.volume_label : `${l.volume_label} · Unidad desconectada`),
    el("div", { class: "path" }, l.full_path),
    el("div", { class: "actions" },
      el("button", { class: "btn small", disabled: !l.connected, onclick: () => safe(() => invoke("reveal", { path: l.full_path })) },
        icon(ICON.folder), "Abrir ubicación en el Explorador"),
      canDeleteCopy ? el("button", { class: "btn small ghost", disabled: !l.connected, onclick: () => deleteFlow([], [l.file_id]) },
        "Eliminar esta copia") : null));
}

// ---------- selección ----------
function toggleSelect(id) {
  if (S.selected.has(id)) S.selected.delete(id); else S.selected.add(id);
  updateSelection();
}
function clearSelection() {
  S.selected.clear();
  updateSelection();
}
function updateSelection() {
  const n = S.selected.size;
  $("selbar").hidden = n === 0;
  $("sel-count").textContent = n === 1 ? "1 seleccionada" : `${n} seleccionadas`;
  $("view").classList.toggle("selecting", n > 0);
  document.querySelectorAll(".tile[data-id]").forEach((t) =>
    t.classList.toggle("selected", S.selected.has(Number(t.dataset.id))));
  document.querySelectorAll(".gcheck").forEach((b) =>
    b.classList.toggle("on", b._ids.length > 0 && b._ids.every((id) => S.selected.has(id))));
}

// ---------- girar (solo en el catálogo) ----------
async function rotate(ids) {
  await invoke("set_rotation", { photoIds: ids, delta: 90 });
  await loadPhotos();
}

// ---------- confirmar ----------
function confirmDialog(title, paragraphs, okLabel, extra = null, danger = true) {
  return new Promise((resolve) => {
    $("c-title").textContent = title;
    $("c-text").replaceChildren(...paragraphs.filter(Boolean).map(([t, cls]) => el("p", { class: cls || false }, t)), ...(extra ? [extra] : []));
    $("c-ok").textContent = okLabel;
    $("c-ok").className = `btn ${danger ? "danger" : "primary"}`;
    $("confirm").hidden = false;
    $("c-cancel").focus();
    const done = (v) => { $("confirm").hidden = true; $("c-ok").onclick = $("c-cancel").onclick = null; document.removeEventListener("keydown", esc, true); resolve(v); };
    const esc = (e) => { if (e.key === "Escape") { e.stopPropagation(); done(false); } };
    document.addEventListener("keydown", esc, true);
    $("c-ok").onclick = () => done(true);
    $("c-cancel").onclick = () => done(false);
  });
}

async function promptDialog(title, value, hint) {
  const input = el("input", { class: "input", type: "text", value });
  setTimeout(() => { input.focus(); input.select(); }, 0);
  input.addEventListener("keydown", (e) => { if (e.key === "Enter") $("c-ok").click(); });
  const ok = await confirmDialog(title, [[hint, "hint"]], "Guardar", input, false);
  return ok ? input.value : null;
}

// ---------- eliminar (Papelera de Windows, siempre con confirmación) ----------
async function deleteFlow(photoIds, fileIds, photoCount) {
  const pv = await invoke("delete_preview", { photoIds, fileIds }).catch((e) => { toast(String(e)); return null; });
  if (!pv) return false;
  if (!pv.files) {
    toast(pv.offline ? "Esas fotos están en una unidad desconectada. Conéctala para poder eliminarlas." : "No hay nada que eliminar.");
    return false;
  }
  const n = photoCount ?? photoIds.length;
  const what = fileIds.length && !photoIds.length && !photoCount
    ? "esta copia"
    : n === 1 ? "esta foto" : `${n} fotos`;
  const paras = [
    [`Se enviará${pv.files > 1 ? "n" : ""} ${pv.files} archivo${pv.files > 1 ? "s" : ""} a la Papelera de reciclaje. Podrás recuperarlos desde allí.`],
    photoIds.length && pv.files > photoIds.length ? ["Algunas fotos están guardadas en más de un sitio: se eliminarán todas sus copias."] : null,
    pv.removable ? [`Atención: ${pv.removable} de ellos están en un pendrive o disco externo. Windows no tiene Papelera ahí, así que se borrarán definitivamente.`, "warn-text"] : null,
    pv.offline ? [`${pv.offline} copia${pv.offline > 1 ? "s están" : " está"} en una unidad desconectada y no se eliminará${pv.offline > 1 ? "n" : ""} ahora.`] : null,
  ];
  const ok = await confirmDialog(`¿Eliminar ${what}?`, paras, pv.removable ? "Eliminar definitivamente" : "Mover a la Papelera");
  if (!ok) return false;
  const rep = await invoke("delete_items", { photoIds, fileIds }).catch((e) => { toast(String(e)); return null; });
  if (!rep) return false;
  S.selected.clear();
  updateSelection();
  await loadOverview();
  await loadPhotos();
  if (rep.failed.length) toast(`Eliminados ${rep.deleted}. No se pudieron eliminar ${rep.failed.length}: ${rep.failed[0][1]}`, 8000);
  else toast(rep.deleted === 1 ? "Eliminada." : `Eliminadas ${rep.deleted}.`);
  return true;
}

async function removeVolume(vol) {
  const ok = await confirmDialog(`¿Quitar «${vol.label}» del catálogo?`, [
    ["App Fotos dejará de mostrar las fotos de esta unidad."],
    ["No se borra ninguna foto del disco. Puedes volver a añadirla cuando quieras."],
  ], "Quitar del catálogo", null, false);
  if (!ok) return;
  await safe(async () => {
    await invoke("remove_volume", { volumeId: vol.id });
    await loadOverview();
    await go({ kind: "fotos" });
    toast(`«${vol.label}» se ha quitado del catálogo. Sus fotos siguen en el disco.`);
  });
}

function bigIcon(path) {
  const big = icon(path);
  big.classList.add("big");
  return big;
}
function soon(title, path, text) {
  return el("div", { class: "empty" }, bigIcon(path), el("h2", {}, title), el("p", {}, text), el("p", {}, el("strong", {}, "Próximamente.")));
}

function tile(p, i) {
  const turned = p.rotation === 90 || p.rotation === 270;
  let ar = p.width && p.height ? p.width / p.height : 1;
  if (turned) ar = 1 / ar;
  const t = el("div", {
    class: `tile${S.selected.has(p.id) ? " selected" : ""}`,
    role: "button",
    tabindex: "0",
    "data-id": p.id,
    style: `width:calc(var(--row) * ${ar.toFixed(3)});flex-grow:${Math.round(ar * 100)}`,
    title: `${p.name}${p.date_approx ? " · fecha aproximada" : ""}${p.offline ? " · unidad desconectada" : ""}`,
    onclick: () => (S.selected.size ? toggleSelect(p.id) : i >= 0 && openViewer(i)),
    onkeydown: (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); t.click(); } },
  });
  t.append(el("button", {
    class: "check", title: "Seleccionar", "aria-label": "Seleccionar",
    onclick: (e) => { e.stopPropagation(); toggleSelect(p.id); },
  }, icon("M9 16.2 4.8 12l-1.4 1.4L9 19 21 7l-1.4-1.4z")));
  if (p.thumb) t.append(el("img", { src: fileSrc(p.thumb), loading: "lazy", alt: p.name, class: p.rotation ? `rot${p.rotation}` : false }));
  else t.append(el("div", { class: "noimg" }, p.kind === "video" ? "Vídeo" : "Sin vista previa", el("br"), p.name));
  const badges = el("div", { class: "badges" });
  if (p.date_approx) badges.append(el("span", { class: "badge", title: "Fecha aproximada" }, "≈ fecha"));
  if (p.offline) badges.append(el("span", { class: "badge", title: "Unidad desconectada" }, icon(ICON.off), "desconectada"));
  if (badges.childNodes.length) t.append(badges);
  if (p.kind === "video") t.append(el("span", { class: "badge play" }, icon(ICON.play)));
  return t;
}

// ---------- visor ----------
async function openViewer(i) {
  S.viewerIndex = i;
  $("viewer").hidden = false;
  await showCurrent();
  $("v-close").focus();
}
function closeViewer() {
  $("viewer").hidden = true;
  $("v-media").replaceChildren();
  S.viewerIndex = -1;
}
async function step(delta) {
  const j = S.viewerIndex + delta;
  if (j < 0 || j >= S.shown.length) return;
  S.viewerIndex = j;
  await showCurrent();
}
async function showCurrent() {
  const p = S.shown[S.viewerIndex];
  if (!p) return closeViewer();
  $("v-prev").disabled = S.viewerIndex === 0;
  $("v-next").disabled = S.viewerIndex === S.shown.length - 1;
  $("v-title").textContent = `${p.name}  ·  ${S.viewerIndex + 1} de ${S.shown.length}`;

  const media = $("v-media");
  media.replaceChildren();
  const path = await invoke("original_path", { photoId: p.id }).catch(() => null);
  if (path && p.kind === "video") {
    media.append(el("video", { src: fileSrc(path), controls: true, autoplay: true }));
  } else if (path) {
    const img = el("img", { src: fileSrc(path), alt: p.name, class: p.rotation ? `rot${p.rotation}` : false });
    // Si el WebView no sabe mostrar el formato (p. ej. HEIC), usamos la miniatura.
    img.onerror = () => { if (p.thumb) img.src = fileSrc(p.thumb); };
    media.append(img);
  } else {
    media.append(el("div", { class: "v-offline" },
      p.thumb ? el("img", { src: fileSrc(p.thumb), alt: p.name, class: p.rotation ? `rot${p.rotation}` : false }) : null,
      el("p", {}, "Unidad desconectada"),
      el("div", {}, "Conecta el pendrive o disco para ver la foto a tamaño completo.")));
  }
  // Precargar la siguiente
  const nx = S.shown[S.viewerIndex + 1];
  if (nx && nx.thumb) new Image().src = fileSrc(nx.thumb);

  renderInfo(p);
}

async function renderInfo(p) {
  const d = parseDate(p.date);
  $("v-date").replaceChildren(
    el("div", {}, d ? cap(fmtFull.format(d)) : "Sin fecha"),
    el("div", { class: p.date_approx ? "approx" : "muted" }, sourceLabel(p)));
  $("v-date-input").value = p.date ? p.date.slice(0, 19) : "";
  $("v-date-reset").hidden = p.date_source !== "manual";

  $("v-place-row").hidden = p.lat == null;
  if (p.lat != null) $("v-place").textContent = `${p.lat.toFixed(5)}, ${p.lon.toFixed(5)}`;

  const box = $("v-locations");
  box.replaceChildren();
  const locs = await invoke("locations", { photoId: p.id }).catch(() => []);
  if (locs.length > 1) box.append(el("p", { class: "hint" }, `Esta foto está guardada en ${locs.length} sitios. Se muestra una sola vez.`));
  for (const l of locs) box.append(locBox(l, locs.length > 1));
}

async function saveDate(value) {
  const p = S.shown[S.viewerIndex];
  if (!p) return;
  await invoke("set_date", { photoId: p.id, date: value });
  const id = p.id;
  await loadPhotos();
  const j = S.shown.findIndex((x) => x.id === id);
  S.viewerIndex = j >= 0 ? j : 0;
  await showCurrent();
  toast(value ? "Fecha guardada en el catálogo. La foto original no se ha modificado." : "Se usa de nuevo la fecha original.");
}

async function viewerRotate() {
  const p = S.shown[S.viewerIndex];
  if (!p) return;
  await rotate([p.id]);
  const j = S.shown.findIndex((x) => x.id === p.id);
  if (j >= 0) S.viewerIndex = j;
  await showCurrent();
}
async function viewerDelete() {
  const p = S.shown[S.viewerIndex];
  if (!p) return;
  const idx = S.viewerIndex;
  if (!(await deleteFlow([p.id], []))) return;
  if (!S.shown.length) return closeViewer();
  S.viewerIndex = Math.min(idx, S.shown.length - 1);
  await showCurrent();
}

// ---------- añadir y escanear ----------
async function pickFolder() {
  const path = await invoke("plugin:dialog|open", {
    options: { directory: true, multiple: false, title: "Elige una carpeta, un pendrive o un disco" },
  }).catch(() => null);
  if (!path) return;
  await safe(async () => {
    await invoke("add_folder", { path });
    setScanning(true);
  });
}

function setScanning(on) {
  $("scanbar").hidden = !on;
  $("btn-add").disabled = on;
  if (on) {
    $("scan-title").textContent = "Buscando fotos…";
    $("scan-detail").textContent = "Solo se leen los archivos; no se cambia nada.";
    $("scan-fill").style.width = "0";
    $("btn-cancel").disabled = false;
  }
}

listen("scan-progress", (e) => {
  const p = e.payload;
  $("scanbar").hidden = false;
  $("scan-title").textContent = p.total ? `Procesando ${Math.min(p.done + 1, p.total)} de ${p.total}` : "Buscando fotos…";
  $("scan-detail").textContent = p.current || "";
  $("scan-fill").style.width = p.total ? `${(100 * p.done) / p.total}%` : "0";
});

listen("scan-done", async (e) => {
  const { reports, error } = e.payload;
  setScanning(false);
  await loadOverview();
  await loadPhotos();
  if (error) return toast(`No se pudo terminar: ${error}`, 8000);
  const sum = (k) => reports.reduce((a, r) => a + r[k], 0);
  const parts = [];
  if (sum("added")) parts.push(`${sum("added")} nuevas`);
  if (sum("updated")) parts.push(`${sum("updated")} actualizadas`);
  if (sum("duplicates")) parts.push(`${sum("duplicates")} repetidas (se muestran una vez)`);
  if (sum("unreadable")) parts.push(`${sum("unreadable")} no se pudieron leer`);
  if (sum("missing")) parts.push(`${sum("missing")} ya no están en la carpeta`);
  const cancelled = reports.some((r) => r.cancelled);
  toast(`${cancelled ? "Escaneo cancelado" : "Listo"}: ${parts.length ? parts.join(", ") : "sin cambios"}.`, 7000);
  renderBanners([]);
});

// ---------- unidades que se conectan ----------
let pendingBanners = [];
function renderBanners(list) {
  if (list) pendingBanners = list;
  const box = $("banners");
  box.replaceChildren();
  for (const b of pendingBanners) {
    if (S.dismissed.has(b.key)) continue;
    box.append(el("div", { class: "banner" },
      icon(ICON.usb),
      el("div", { class: "grow" }, b.text),
      ...b.actions.map(([label, fn, primary]) => el("button", { class: `btn small${primary ? " primary" : ""}`, onclick: fn }, label)),
      el("button", { class: "btn small ghost", onclick: () => { S.dismissed.add(b.key); renderBanners(); } }, "Ahora no")));
  }
}

async function checkDrives() {
  const r = await invoke("check_drives").catch(() => null);
  if (!r) return;
  const before = JSON.stringify(S.volumes.map((v) => [v.id, v.connected, v.mount_root]));
  await loadOverview();
  const after = JSON.stringify(S.volumes.map((v) => [v.id, v.connected, v.mount_root]));
  if (before !== after) await loadPhotos();

  const list = pendingBanners.filter((b) => !S.dismissed.has(b.key));
  for (const v of r.reconnected) {
    S.dismissed.delete(`vol-${v.id}`);
    list.push({
      key: `vol-${v.id}`,
      text: `Se ha conectado «${v.label}» (${v.mount_root}). Ya está en tu catálogo.`,
      actions: [
        ["Abrir su catálogo", () => { S.dismissed.add(`vol-${v.id}`); renderBanners(); go({ kind: "unidad", id: v.id }); }, true],
        ["Buscar cambios", () => { S.dismissed.add(`vol-${v.id}`); renderBanners(); safe(() => invoke("rescan_volume", { volumeId: v.id }).then(() => setScanning(true))); }],
      ],
    });
  }
  for (const v of r.new_removable) {
    const key = `new-${v.key}`;
    if (list.some((b) => b.key === key)) continue;
    list.push({
      key,
      text: `Se ha conectado «${v.label}» (${v.mount_root}). ¿Quieres añadir sus fotos?`,
      actions: [["Añadir por primera vez", () => {
        S.dismissed.add(key); renderBanners();
        safe(() => invoke("add_folder", { path: v.mount_root }).then(() => setScanning(true)));
      }, true]],
    });
  }
  renderBanners(list);
}

// ---------- eventos ----------
$("btn-add").addEventListener("click", pickFolder);
$("btn-cancel").addEventListener("click", () => {
  invoke("cancel_scan");
  $("btn-cancel").disabled = true;
  $("scan-title").textContent = "Cancelando…";
});
let searchTimer;
$("search").addEventListener("input", () => {
  clearTimeout(searchTimer);
  searchTimer = setTimeout(applySearch, 150);
});
document.querySelectorAll(".nav[data-view]").forEach((b) =>
  b.addEventListener("click", () => go({ kind: b.dataset.view })));

$("v-close").addEventListener("click", closeViewer);
$("sel-clear").addEventListener("click", clearSelection);
$("sel-rotate").addEventListener("click", () => safe(() => rotate([...S.selected])));
$("sel-delete").addEventListener("click", () => deleteSmart([...S.selected]));
$("v-rotate").addEventListener("click", () => safe(viewerRotate));
$("v-delete").addEventListener("click", viewerDelete);
$("v-prev").addEventListener("click", () => step(-1));
$("v-next").addEventListener("click", () => step(1));
$("v-info-toggle").addEventListener("click", () => $("viewer").classList.toggle("with-info"));
$("v-date-save").addEventListener("click", () => {
  const v = $("v-date-input").value;
  if (!v) return toast("Elige una fecha.");
  safe(() => saveDate(v.length === 16 ? `${v}:00` : v));
});
$("v-date-reset").addEventListener("click", () => safe(() => saveDate(null)));

document.addEventListener("keydown", (e) => {
  if (!$("confirm").hidden) return;
  if ($("viewer").hidden) {
    if (e.key === "/" && document.activeElement !== $("search")) { e.preventDefault(); $("search").focus(); }
    if (e.target.tagName === "INPUT") return;
    if (e.key === "Escape" && S.selected.size) clearSelection();
    if (e.key === "Delete" && S.selected.size) deleteSmart([...S.selected]);
    return;
  }
  if (e.target.tagName === "INPUT") return;
  if (e.key === "Escape") closeViewer();
  else if (e.key === "Delete") viewerDelete();
  else if (e.key.toLowerCase() === "r") safe(viewerRotate);
  else if (e.key === "ArrowLeft") step(-1);
  else if (e.key === "ArrowRight") step(1);
  else if (e.key.toLowerCase() === "i") $("viewer").classList.toggle("with-info");
});

// ---------- inicio ----------
(async () => {
  invoke("plugin:app|version").then((v) => { if (v) $("version").textContent = `Versión ${v}`; }).catch(() => {});
  await safe(loadOverview);
  await safe(loadPhotos);
  await checkDrives();
  setInterval(checkDrives, 4000);
})();
