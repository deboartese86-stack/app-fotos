"use strict";

// ---------- puente con la app (Tauri) ----------
const T = window.__TAURI__;
const rawInvoke = (cmd, args) => T.core.invoke(cmd, args);
// Todas las fotos del catálogo se piden muchas veces (casi cada vista las usa).
// Se guardan en memoria y se vuelven a pedir solo si algo pudo cambiar: cualquier
// orden que no sea de solo lectura, o un escaneo que trajo novedades.
const READ_ONLY = new Set(["timeline", "overview", "places", "locations", "folders", "timeline_folders", "folder_file_ids",
  "review", "similar", "platform", "storage_roots", "trash_list", "space", "original_path", "version", "content_status",
  "content_search", "faces_status", "persons", "my_albums", "private_status", "sent_photo_ids", "documents", "low_space",
  "check_drives", "auto_scan", "read_original", "delete_preview", "move_plan", "backup_plan", "send_plan", "find_computers",
  "content_start", "faces_start", "cancel_scan", "preview_path"]);
let timelineCache = null;
function dropTimelineCache() { timelineCache = null; }
const invoke = (cmd, args) => {
  if (cmd === "timeline" && args?.volumeId == null) {
    if (!timelineCache) timelineCache = rawInvoke(cmd, args).catch((e) => { timelineCache = null; throw e; });
    // Copia: algunas vistas ordenan o cambian la lista que reciben.
    return timelineCache.then((all) => all.slice());
  }
  if (!READ_ONLY.has(cmd)) dropTimelineCache();
  return rawInvoke(cmd, args);
};
const listen = (ev, cb) => T.event.listen(ev, cb);
// Formatos que el visor web no muestra: la app prepara una copia JPEG para verlos.
const NEEDS_PREVIEW = /\.(heic|heif|hif|heics|jxl|dng|tiff?|cr2|cr3|crw|nef|nrw|arw|srf|sr2|orf|rw2|rwl|raf|pef|srw|3fr|mrw|kdc|dcr|erf|iiq|mef|mos|x3f)$/i;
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
  platform: "windows",
  trash: { own_trash: false, items: [] },
  trashSel: new Set(),
};
const isMobile = () => S.platform === "android";
// Puente con Android (lo pone MainActivity). En Windows no existe.
const Android = window.AppFotosAndroid || null;
function mediaScan(paths) {
  try { if (Android && paths && paths.length) Android.scanFiles(JSON.stringify(paths)); } catch {}
}
const fmtSize = (b) => {
  if (b == null) return "?";
  if (b < 1024 * 1024) return `${Math.max(1, Math.round(b / 1024))} KB`;
  if (b < 1024 ** 3) return `${(b / 1024 ** 2).toFixed(b < 10 * 1024 ** 2 ? 1 : 0)} MB`;
  return `${(b / 1024 ** 3).toFixed(1)} GB`;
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
  heart: "M12 21.35l-1.45-1.32C5.4 15.36 2 12.28 2 8.5 2 5.42 4.42 3 7.5 3c1.74 0 3.41.81 4.5 2.09C13.09 3.81 14.76 3 16.5 3 19.58 3 22 5.42 22 8.5c0 3.78-3.4 6.86-8.55 11.54L12 21.35z",
  phone: "M17 1H7a2 2 0 0 0-2 2v18a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V3a2 2 0 0 0-2-2zm0 18H7V5h10v14z",
  sd: "M18 2h-8L4 8v12a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V4a2 2 0 0 0-2-2zm-6 6h-2V4h2v4zm3 0h-2V4h2v4zm3 0h-2V4h2v4z",
  lock: "M18 8h-1V6a5 5 0 0 0-10 0v2H6a2 2 0 0 0-2 2v10c0 1.1.9 2 2 2h12a2 2 0 0 0 2-2V10a2 2 0 0 0-2-2zm-6 9a2 2 0 1 1 0-4 2 2 0 0 1 0 4zm3.1-9H8.9V6a3.1 3.1 0 0 1 6.2 0v2z",
  restore: "M13 3a9 9 0 0 0-9 9H1l3.9 3.9.1.1L9 12H6a7 7 0 1 1 2.05 4.95l-1.42 1.42A9 9 0 1 0 13 3z",
  folder: "M10 4H4a2 2 0 0 0-2 2v12c0 1.1.9 2 2 2h16a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-8l-2-2z",
};

// ---------- fechas en español ----------
const MESES = LANG === "it"
  ? ["gennaio", "febbraio", "marzo", "aprile", "maggio", "giugno", "luglio", "agosto", "settembre", "ottobre", "novembre", "dicembre"]
  : ["enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre", "octubre", "noviembre", "diciembre"];
const fmtDay = new Intl.DateTimeFormat(LOCALE, { weekday: "short", day: "numeric", month: "short", year: "numeric" });
const fmtFull = new Intl.DateTimeFormat(LOCALE, { weekday: "long", day: "numeric", month: "long", year: "numeric", hour: "2-digit", minute: "2-digit" });
const parseDate = (s) => (s ? new Date(s) : null); // "YYYY-MM-DDTHH:MM:SS" = hora local
const ymd = (s) => (s || "").slice(0, 10);
const cap = (s) => s.charAt(0).toUpperCase() + s.slice(1);

function sourceLabel(p) {
  switch (p.date_source) {
    case "exif": return "Fecha de la cámara";
    case "google": return "Fecha guardada por Google Fotos";
    case "video": return "Fecha de grabación del vídeo";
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
    S.space = await invoke("space").catch(() => null);
    S.reviewTab ??= "espacio";
    S.sentIds = isMobile() ? await invoke("sent_photo_ids").catch(() => []) : [];
    if (S.reviewTab === "documentos") S.docIds = await invoke("documents").catch(() => []);
    S.similar = await invoke("similar").catch(() => []);
    if (S.reviewTab === "parecidas") {
      const all = await invoke("timeline", { volumeId: null });
      const byId = new Map(all.map((p) => [p.id, p]));
      S.similarGroups = S.similar.map((g) => Object.assign(g.ids.map((id) => byId.get(id)).filter(Boolean), { kind: g.kind })).filter((g) => g.length > 1);
      S.shown = S.similarGroups.flat();
      return renderView();
    }
    if (["capturas", "videos", "enpc", "documentos"].includes(S.reviewTab)) {
      const all = await invoke("timeline", { volumeId: null });
      const ids = new Set(S.reviewTab === "capturas" ? (S.space?.screenshots || []) : S.reviewTab === "enpc" ? S.sentIds
        : S.reviewTab === "documentos" ? S.docIds : (S.space?.report.big_videos || []).map(([id]) => id));
      S.shown = all.filter((p) => ids.has(p.id));
      if (S.reviewTab === "videos") S.shown.sort((a, b) => b.size - a.size);
    } else {
      S.shown = S.reviewTab === "duplicadas" ? S.review.duplicates.map((g) => g.photo) : S.reviewTab === "borrosas" ? S.review.blurry : [];
    }
    return renderView();
  }
  const k = S.view.kind;
  if (k === "herramientas") {
    S.photos = []; S.shown = [];
    S.priv = await invoke("private_status").catch(() => null);
    S.space = await invoke("space").catch(() => null);
    S.facesOn = (await invoke("faces_status").catch(() => null))?.enabled;
    if (!S.tgLoading) {
      S.tgLoading = true;
      tgStatus().finally(() => { S.tgLoading = false; if (S.view.kind === "herramientas") renderView(); });
    }
    if (!S.megaLoading) {
      S.megaLoading = true;
      megaStatus().finally(() => { S.megaLoading = false; if (S.view.kind === "herramientas") renderView(); });
    }
    return renderView();
  }
  if (k === "albumes" || k === "mialbum") {
    S.myAlbums = await invoke("my_albums");
    const all = await invoke("timeline", { volumeId: null });
    S.byId = new Map(all.map((p) => [p.id, p]));
    if (k === "albumes") { S.folders = await invoke("folders").catch(() => []); S.photos = []; S.shown = []; return renderView(); }
    const a = S.myAlbums.find(([id]) => id === S.view.id);
    S.photos = a ? a[2].map((id) => S.byId.get(id)).filter(Boolean)
      .sort((x, y) => (y.date || "").localeCompare(x.date || "")) : [];
    return applySearch();
  }
  if (k === "privada") {
    S.priv = await invoke("private_status");
    S.photos = S.priv.open ? await invoke("private_timeline") : [];
    return applySearch();
  }
  if (k === "papelera") {
    S.trash = await invoke("trash_list");
    S.photos = [];
    S.shown = [];
    return renderView();
  }
  if (k === "lugares" || k === "lugar" || k === "album" || S.sortBy === "lugar") {
    S.places = await invoke("places");
    S.albumOf = new Map(S.places.members.map(([a, p]) => [p, a]));
  }
  if (k === "lugares" && S.placesTab === "mapa") {
    S.mapPhotos = (await invoke("timeline", { volumeId: null })).filter((p) => p.lat != null && p.lon != null);
    S.photos = []; S.shown = [];
    return renderView();
  }
  if (k === "mapa-sel") {
    S.photos = (await invoke("timeline", { volumeId: null })).filter((p) => S.view.ids.includes(p.id));
    return applySearch();
  }
  if (k === "personas" || k === "persona") {
    S.faces = await invoke("faces_status").catch(() => null);
    S.persons = S.faces?.enabled ? await invoke("persons").catch(() => []) : [];
    if (k === "personas") { S.photos = []; S.shown = []; return renderView(); }
    const per = S.persons.find((x) => x.id === S.view.id);
    if (!per) return go({ kind: "personas" });
    const ids = new Set(per.photo_ids);
    S.photos = (await invoke("timeline", { volumeId: null })).filter((p) => ids.has(p.id));
    return applySearch();
  }
  if (k === "lugares" || k === "lugar" || k === "carpetas") {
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
  } else if (k === "recuerdo") {
    const { day, from, to } = S.view;
    S.photos = (await invoke("timeline", { volumeId: null })).filter((p) => {
      if (!memoryOk(p)) return false;
      const d = ymd(p.date);
      return day ? d === day : d >= from && d <= to;
    });
    S.photos.sort((x, y) => (y.date || "").localeCompare(x.date || ""));
  } else if (k === "favoritas") {
    S.photos = (await invoke("timeline", { volumeId: null })).filter((p) => p.favorite);
  } else if (k === "videos") {
    // Solo una forma de verlos: los mismos vídeos del catálogo, por fecha.
    S.photos = (await invoke("timeline", { volumeId: null })).filter((p) => p.kind === "video")
      .sort((x, y) => (y.date || "").localeCompare(x.date || ""));
  } else {
    S.photos = await invoke("timeline", { volumeId: k === "unidad" ? S.view.id : null });
  }
  applySearch();
}

// ---------- buscar por lo que sale en la foto (clases de ImageNet) ----------
const CONCEPT_LABELS = {"perro":[151,152,153,154,155,156,157,158,159,160,161,162,163,164,165,166,167,168,169,170,171,172,173,174,175,176,177,178,179,180,181,182,183,184,185,186,187,188,189,190,191,192,193,194,195,196,197,198,199,200,201,202,203,204,205,206,207,208,209,210,211,212,213,214,215,216,217,218,219,220,221,222,223,224,225,226,227,228,229,230,231,232,233,234,235,236,237,238,239,240,241,242,243,244,245,246,247,248,249,250,251,252,253,254,255,256,257,258,259,260,261,262,263,264,265,266,267,268],"gato":[281,282,283,284,285],"pajaro":[7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100,127,128,129,130,131,132,133,134,135,136,137,138,139,140,141,142,143,144,145,146],"playa":[977,978],"mar":[460,976,977,978],"montana":[970,972,979,980],"lago":[975],"nieve":[450,537,795,802,970],"coche":[436,468,479,511,581,609,627,656,661,717,734,751,817],"camper":[656,675,757],"tienda":[672],"moto":[665,670],"bicicleta":[444,671,870],"barco":[472,484,510,554,576,625,628,693,724,780,814,871,913,914],"avion":[404,405,895,908],"tren":[466,547,565,705,820,829],"comida":[415,440,441,504,762,907,923,924,925,926,927,928,929,930,931,932,933,934,935,936,937,938,939,940,941,942,943,944,945,946,947,948,949,950,951,952,953,954,955,956,957,958,959,960,961,962,963,964,965,966,967,968,969],"pizza":[963],"helado":[928,929],"vino":[907,966],"cafe":[504,550,967,968],"flor":[738,985,986],"caballo":[339],"vaca":[345],"pez":[0,1,2,3,4,5,6,389,390,391,392,393,394,395,396,397],"mariposa":[321,322,323,324,325,326],"ordenador":[527,620,664,681,782],"telefono":[487,528],"castillo":[483,698],"iglesia":[497,663,668],"puente":[821,839,888],"pato":[97,98,99,100],"gallina":[7,8],"pinguino":[145],"loro":[87,88,89,90],"lobo":[269,270,271,272],"zorro":[277,278,279,280],"leon":[291],"tigre":[292],"oso":[294,295,296,297],"abeja":[309],"mariquita":[301],"conejo":[330,331,332],"hamster":[333],"erizo":[334],"ardilla":[335],"cebra":[340],"cerdo":[341],"oveja":[348,349],"mono":[365,366,367,368,369,370,371,372,373,374,375,376,377,378,379,380,381,382,383,384],"elefante":[101,385,386],"tortuga":[33,34,35,36,37],"serpiente":[52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68],"rana":[30,31,32],"arana":[72,73,74,75,76,77],"tiburon":[2,3,4],"medusa":[107],"paraguas":[879],"guitarra":[402,546],"piano":[579,881],"acordeon":[401],"sofa":[831],"silla":[423,559,765],"mesa":[532],"reloj":[409,530,531,892],"gafas":[836,837],"sombrero":[515,808],"zapatos":[514,770,774],"mochila":[414],"bolso":[748],"bikini":[445],"peluche":[850],"globo":[417],"vela":[470],"camara":[732,759],"television":[851],"libro":[921],"pelota":[430,805,852],"bandera":[557],"faro":[437],"fuente":[562],"acantilado":[972],"autobus":[654,779,874],"camion":[555,569,675,864,867],"tractor":[866],"hamburguesa":[933],"perritocaliente":[934],"fruta":[948,949,950,951,952,953,954,955,956,957],"manzana":[948],"fresa":[949],"naranja":[950],"limon":[951],"platano":[954],"pina":[953],"verdura":[936,937,938,939,940,941,942,943,944,945],"seta":[947,992],"pan":[930,931],"pasta":[959],"sopa":[925],"postre":[927,928,929,960],"cerveza":[440,441],"panaderia":[415],"restaurante":[762],"cine":[498],"paisaje":[970,971,972,973,974,975,976,977,978,979,980,437,483,562,821,839,888],"animal":[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100,101,102,103,104,105,106,107,108,109,110,111,112,113,114,115,116,117,118,119,120,121,122,123,124,125,126,127,128,129,130,131,132,133,134,135,136,137,138,139,140,141,142,143,144,145,146,147,148,149,150,151,152,153,154,155,156,157,158,159,160,161,162,163,164,165,166,167,168,169,170,171,172,173,174,175,176,177,178,179,180,181,182,183,184,185,186,187,188,189,190,191,192,193,194,195,196,197,198,199,200,201,202,203,204,205,206,207,208,209,210,211,212,213,214,215,216,217,218,219,220,221,222,223,224,225,226,227,228,229,230,231,232,233,234,235,236,237,238,239,240,241,242,243,244,245,246,247,248,249,250,251,252,253,254,255,256,257,258,259,260,261,262,263,264,265,266,267,268,269,270,271,272,273,274,275,276,277,278,279,280,281,282,283,284,285,286,287,288,289,290,291,292,293,294,295,296,297,298,299,300,301,302,303,304,305,306,307,308,309,310,311,312,313,314,315,316,317,318,319,320,321,322,323,324,325,326,327,328,329,330,331,332,333,334,335,336,337,338,339,340,341,342,343,344,345,346,347,348,349,350,351,352,353,354,355,356,357,358,359,360,361,362,363,364,365,366,367,368,369,370,371,372,373,374,375,376,377,378,379,380,381,382,383,384,385,386,387,388,389,390,391,392,393,394,395,396,397],"vehiculo":[404,405,436,444,466,468,472,479,484,510,511,547,554,555,565,569,576,581,609,625,627,628,654,656,661,665,670,671,675,693,705,717,724,734,751,757,779,780,814,817,820,829,864,866,867,870,871,874,895,908,913,914]};
const CONCEPT_WORDS = {"perro":"perro","perros":"perro","perrito":"perro","perritos":"perro","cane":"perro","cani":"perro","cagnolino":"perro","dog":"perro","gato":"gato","gatos":"gato","gatito":"gato","gatitos":"gato","gatto":"gato","gatti":"gato","gattino":"gato","cat":"gato","pajaro":"pajaro","pajaros":"pajaro","ave":"pajaro","aves":"pajaro","uccello":"pajaro","uccelli":"pajaro","playa":"playa","playas":"playa","spiaggia":"playa","spiagge":"playa","arena":"playa","sabbia":"playa","mar":"mar","mare":"mar","costa":"mar","montana":"montana","montanas":"montana","montagna":"montana","montagne":"montana","monte":"montana","volcan":"montana","vulcano":"montana","valle":"montana","lago":"lago","laghi":"lago","lagos":"lago","nieve":"nieve","neve":"nieve","esqui":"nieve","sci":"nieve","coche":"coche","coches":"coche","auto":"coche","automobile":"coche","macchina":"coche","carro":"coche","camper":"camper","autocaravana":"camper","caravana":"camper","furgoneta":"camper","furgon":"camper","furgone":"camper","van":"camper","roulotte":"camper","tienda":"tienda","campana":"tienda","camping":"tienda","campeggio":"tienda","tenda":"tienda","moto":"moto","motos":"moto","motocicleta":"moto","scooter":"moto","vespa":"moto","motorino":"moto","bici":"bicicleta","bicicleta":"bicicleta","bicicletas":"bicicleta","bicicletta":"bicicleta","barco":"barco","barcos":"barco","barca":"barco","barche":"barco","nave":"barco","navi":"barco","velero":"barco","lancha":"barco","avion":"avion","aviones":"avion","aereo":"avion","aerei":"avion","tren":"tren","trenes":"tren","treno":"tren","treni":"tren","comida":"comida","comidas":"comida","plato":"comida","platos":"comida","cibo":"comida","piatto":"comida","piatti":"comida","pizza":"pizza","pizzas":"pizza","helado":"helado","helados":"helado","gelato":"helado","gelati":"helado","vino":"vino","vinos":"vino","vini":"vino","cafe":"cafe","caffe":"cafe","taza":"cafe","tazza":"cafe","flor":"flor","flores":"flor","fiore":"flor","fiori":"flor","caballo":"caballo","caballos":"caballo","cavallo":"caballo","cavalli":"caballo","vaca":"vaca","vacas":"vaca","mucca":"vaca","mucche":"vaca","toro":"vaca","pez":"pez","peces":"pez","pescado":"pez","pesce":"pez","pesci":"pez","mariposa":"mariposa","mariposas":"mariposa","farfalla":"mariposa","farfalle":"mariposa","ordenador":"ordenador","computadora":"ordenador","portatil":"ordenador","computer":"ordenador","telefono":"telefono","movil":"telefono","celular":"telefono","cellulare":"telefono","castillo":"castillo","castillos":"castillo","castello":"castillo","castelli":"castillo","palacio":"castillo","palazzo":"castillo","iglesia":"iglesia","iglesias":"iglesia","chiesa":"iglesia","chiese":"iglesia","puente":"puente","puentes":"puente","ponte":"puente","ponti":"puente","pato":"pato","patos":"pato","anatra":"pato","anatre":"pato","oca":"pato","ganso":"pato","cisne":"pato","cigno":"pato","gallina":"gallina","gallinas":"gallina","gallo":"gallina","pollo":"gallina","galline":"gallina","pinguino":"pinguino","pinguini":"pinguino","pinguinos":"pinguino","loro":"loro","loros":"loro","pappagallo":"loro","pappagalli":"loro","cotorra":"loro","lobo":"lobo","lobos":"lobo","lupo":"lobo","lupi":"lobo","zorro":"zorro","zorros":"zorro","volpe":"zorro","volpi":"zorro","leon":"leon","leones":"leon","leone":"leon","leoni":"leon","tigre":"tigre","tigres":"tigre","tigri":"tigre","oso":"oso","osos":"oso","orso":"oso","orsi":"oso","abeja":"abeja","abejas":"abeja","ape":"abeja","api":"abeja","mariquita":"mariquita","mariquitas":"mariquita","coccinella":"mariquita","coccinelle":"mariquita","conejo":"conejo","conejos":"conejo","liebre":"conejo","coniglio":"conejo","conigli":"conejo","lepre":"conejo","hamster":"hamster","criceto":"hamster","erizo":"erizo","erizos":"erizo","riccio":"erizo","ricci":"erizo","istrice":"erizo","ardilla":"ardilla","ardillas":"ardilla","scoiattolo":"ardilla","scoiattoli":"ardilla","cebra":"cebra","cebras":"cebra","zebra":"cebra","zebre":"cebra","cerdo":"cerdo","cerdos":"cerdo","chancho":"cerdo","maiale":"cerdo","maiali":"cerdo","oveja":"oveja","ovejas":"oveja","carnero":"oveja","pecora":"oveja","pecore":"oveja","mono":"mono","monos":"mono","simio":"mono","scimmia":"mono","scimmie":"mono","gorila":"mono","gorilla":"mono","elefante":"elefante","elefantes":"elefante","elefanti":"elefante","tortuga":"tortuga","tortugas":"tortuga","tartaruga":"tortuga","tartarughe":"tortuga","serpiente":"serpiente","serpientes":"serpiente","culebra":"serpiente","serpente":"serpiente","serpenti":"serpiente","rana":"rana","ranas":"rana","sapo":"rana","rane":"rana","arana":"arana","aranas":"arana","ragno":"arana","ragni":"arana","tiburon":"tiburon","tiburones":"tiburon","squalo":"tiburon","squali":"tiburon","medusa":"medusa","medusas":"medusa","meduse":"medusa","paraguas":"paraguas","sombrilla":"paraguas","ombrello":"paraguas","ombrelli":"paraguas","ombrellone":"paraguas","guitarra":"guitarra","guitarras":"guitarra","chitarra":"guitarra","chitarre":"guitarra","piano":"piano","pianos":"piano","pianoforte":"piano","acordeon":"acordeon","fisarmonica":"acordeon","sofa":"sofa","sofas":"sofa","divan":"sofa","divano":"sofa","silla":"silla","sillas":"silla","sedia":"silla","sedie":"silla","mecedora":"silla","mesa":"mesa","mesas":"mesa","tavolo":"mesa","tavola":"mesa","reloj":"reloj","relojes":"reloj","orologio":"reloj","orologi":"reloj","gafas":"gafas","lentes":"gafas","anteojos":"gafas","occhiali":"gafas","sombrero":"sombrero","sombreros":"sombrero","cappello":"sombrero","cappelli":"sombrero","zapato":"zapatos","zapatos":"zapatos","zapatillas":"zapatos","bota":"zapatos","botas":"zapatos","sandalia":"zapatos","sandalias":"zapatos","scarpa":"zapatos","scarpe":"zapatos","stivali":"zapatos","sandali":"zapatos","mochila":"mochila","mochilas":"mochila","zaino":"mochila","zaini":"mochila","bolso":"bolso","bolsos":"bolso","cartera":"bolso","borsa":"bolso","borse":"bolso","borsetta":"bolso","bikini":"bikini","biquini":"bikini","banador":"bikini","costume":"bikini","peluche":"peluche","peluches":"peluche","osito":"peluche","orsacchiotto":"peluche","globo":"globo","globos":"globo","palloncino":"globo","palloncini":"globo","vela":"vela","velas":"vela","candela":"vela","candele":"vela","camara":"camara","fotocamera":"camara","macchinetta":"camara","polaroid":"camara","television":"television","tele":"television","televisor":"television","televisione":"television","tv":"television","libro":"libro","libros":"libro","libri":"libro","pelota":"pelota","pelotas":"pelota","balon":"pelota","futbol":"pelota","baloncesto":"pelota","tenis":"pelota","palla":"pelota","palloni":"pelota","pallone":"pelota","calcio":"pelota","basket":"pelota","bandera":"bandera","banderas":"bandera","bandiera":"bandera","bandiere":"bandera","faro":"faro","faros":"faro","fari":"faro","fuente":"fuente","fuentes":"fuente","fontana":"fuente","fontane":"fuente","acantilado":"acantilado","acantilados":"acantilado","scogliera":"acantilado","rupe":"acantilado","autobus":"autobus","bus":"autobus","colectivo":"autobus","pullman":"autobus","camion":"camion","camiones":"camion","camioneta":"camion","bomberos":"camion","tractor":"tractor","tractores":"tractor","trattore":"tractor","trattori":"tractor","hamburguesa":"hamburguesa","hamburguesas":"hamburguesa","hamburger":"hamburguesa","hotdog":"perritocaliente","panino":"perritocaliente","wurstel":"perritocaliente","fruta":"fruta","frutas":"fruta","frutta":"fruta","manzana":"manzana","manzanas":"manzana","mela":"manzana","mele":"manzana","fresa":"fresa","fresas":"fresa","frutilla":"fresa","fragola":"fresa","fragole":"fresa","naranja":"naranja","naranjas":"naranja","arancia":"naranja","arance":"naranja","limon":"limon","limones":"limon","limone":"limon","limoni":"limon","platano":"platano","platanos":"platano","banana":"platano","bananas":"platano","banane":"platano","pina":"pina","ananas":"pina","verdura":"verdura","verduras":"verdura","hortalizas":"verdura","verdure":"verdura","ortaggi":"verdura","seta":"seta","setas":"seta","hongo":"seta","hongos":"seta","champinon":"seta","fungo":"seta","funghi":"seta","pan":"pan","panes":"pan","baguette":"pan","pane":"pan","pasta":"pasta","espagueti":"pasta","spaghetti":"pasta","carbonara":"pasta","sopa":"sopa","caldo":"sopa","zuppa":"sopa","minestra":"sopa","brodo":"sopa","postre":"postre","postres":"postre","dulce":"postre","dulces":"postre","dolce":"postre","dolci":"postre","tarta":"postre","pastel":"postre","cerveza":"cerveza","cervezas":"cerveza","birra":"cerveza","birre":"cerveza","panaderia":"panaderia","pasteleria":"panaderia","panetteria":"panaderia","pasticceria":"panaderia","restaurante":"restaurante","restaurantes":"restaurante","ristorante":"restaurante","ristoranti":"restaurante","trattoria":"restaurante","cine":"cine","cinema":"cine","paisaje":"paisaje","paisajes":"paisaje","naturaleza":"paisaje","panorama":"paisaje","vista":"paisaje","vistas":"paisaje","paesaggio":"paisaje","paesaggi":"paisaje","natura":"paisaje","animal":"animal","animales":"animal","animale":"animal","animali":"animal","mascota":"animal","mascotas":"animal","bicho":"animal","vehiculo":"vehiculo","vehiculos":"vehiculo","veicolo":"vehiculo","veicoli":"vehiculo","transporte":"vehiculo","trasporto":"vehiculo","comer":"comida","cena":"comida","almuerzo":"comida","desayuno":"comida","pranzo":"comida","colazione":"comida","mangiare":"comida","bicis":"bicicleta","biciclette":"bicicleta","ciclismo":"bicicleta","bosque":"paisaje","bosques":"paisaje","arbol":"paisaje","arboles":"paisaje","selva":"paisaje","campo":"paisaje","prado":"paisaje","pradera":"paisaje","sendero":"paisaje","excursion":"paisaje","senderismo":"paisaje","bosco":"paisaje","boschi":"paisaje","albero":"paisaje","alberi":"paisaje","foresta":"paisaje","prato":"paisaje","sentiero":"paisaje","escursione":"paisaje","trekking":"paisaje"};

listen("content-progress", (e) => { S.content = e.payload; });
listen("faces-progress", (e) => {
  S.faces = e.payload;
  if (S.view.kind !== "personas") return;
  const now = Date.now();
  if (now - (S.facesRefresh || 0) > 8000) { S.facesRefresh = now; loadPhotos(); }  // como mucho cada 8 s
});
listen("faces-done", async () => {
  S.faces = await invoke("faces_status").catch(() => S.faces);
  if (S.view.kind === "personas") loadPhotos();
});
listen("content-done", async () => { S.content = await invoke("content_status").catch(() => S.content); if (S.contentWords?.length) applySearch(); });
invoke("content_status").then((c) => { S.content = c; }).catch(() => {});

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
  return tokens.every((t) => {
    // Palabras especiales: «vídeos», «fotos», «favoritas» filtran por tipo (también en italiano).
    if (/^videos?$/.test(t)) return p.kind === "video";
    if (/^(fotos?|imagenes|immagini)$/.test(t)) return p.kind !== "video";
    if (/^(favoritas?|favoritos?|preferit[aei]|preferiti)$/.test(t)) return !!p.favorite;
    return hay.includes(t);
  });
}
// La palabra exacta, sin la «s» del plural, o una palabra conocida que empiece igual («monta» → montaña).
function findConcept(t) {
  if (CONCEPT_WORDS[t]) return CONCEPT_WORDS[t];
  const sing = t.replace(/(es|s)$/, "");
  if (sing.length >= 3 && CONCEPT_WORDS[sing]) return CONCEPT_WORDS[sing];
  if (t.length >= 4) {
    const k = Object.keys(CONCEPT_WORDS).find((w) => w.startsWith(t));
    if (k) return CONCEPT_WORDS[k];
  }
  return null;
}
let searchSeq = 0;
async function applySearch() {
  const q = normalize($("search").value.trim());
  const tokens = q.split(/\s+/).filter((t) => t && t !== "de" && t !== "di");
  const seq = ++searchSeq;
  // Palabras como «gato» o «playa»: fotos donde sale eso.
  const content = new Map();
  for (const t of tokens) {
    const c = findConcept(t);
    if (!c) continue;
    const ids = await invoke("content_search", { labels: CONCEPT_LABELS[c] }).catch(() => []);
    content.set(t, new Set(ids));
  }
  if (seq !== searchSeq) return;  // ya se escribió otra cosa
  S.contentWords = [...content.keys()];
  S.shown = tokens.length
    ? S.photos.filter((p) => tokens.every((t) => (content.has(t) && content.get(t).has(p.id)) || matches(p, [t])))
    : S.photos;
  renderView();
  queueVideoThumbs(S.shown);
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
      icon(isMobile() ? (v.removable ? ICON.sd : ICON.phone) : (v.removable ? ICON.usb : ICON.disk)),
      el("span", { class: "grow" },
        el("span", {}, v.label),
        el("span", { class: "sub" }, v.connected ? `${v.photo_count} fotos · ${v.mount_root}` : "Unidad desconectada")),
    ));
  }
  const TOOL_VIEWS = ["herramientas", "revisar", "privada", "papelera"];
  const sel = TOOL_VIEWS.includes(S.view.kind) ? "herramientas"
    : ["mialbum", "favoritas", "videos"].includes(S.view.kind) ? "albumes" : S.view.kind === "carpetas-sel" ? "carpetas"
    : ["album", "mapa-sel", "lugar"].includes(S.view.kind) ? "lugares" : S.view.kind === "persona" ? "personas" : S.view.kind === "recuerdo" ? "fotos" : S.view.kind;
  document.querySelectorAll(".nav[data-view]").forEach((b) =>
    b.classList.toggle("active", b.dataset.view === sel));
}

async function go(view, back = false) {
  if (S.view.kind === "privada" && view.kind !== "privada") invoke("private_lock").catch(() => {});
  if (!back) {
    S.hist ??= [];
    S.hist.push(S.view);
    if (S.hist.length > 50) S.hist.shift();
  }
  S.view = view;
  S.selectMode = false;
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
  v.classList.toggle("selecting", S.selected.size > 0 || !!S.selectMode);
  if (S.view.kind === "lugares") return renderAlbums(v);
  if (S.view.kind === "lugar") return renderPlace(v);
  if (S.view.kind === "album") return renderAlbum(v);
  if (S.view.kind === "carpetas") return renderFolders(v);
  if (S.view.kind === "personas") return renderPersons(v);
  if (S.view.kind === "persona") {
    const per = (S.persons || []).find((x) => x.id === S.view.id);
    if (!per) return;
    v.append(el("div", { class: "section-head wrap" },
      el("button", { class: "btn ghost", onclick: () => go({ kind: "personas" }) }, "← Personas"),
      faceImg(per, "person-head"),
      el("h1", {}, personName(per)),
      el("button", { class: `btn${S.selectMode || S.selected.size ? "" : " primary"}`, id: "person-select",
        onclick: () => { S.selectMode = !(S.selectMode || S.selected.size); if (!S.selectMode) S.selected.clear(); updateSelection(); } },
        S.selectMode || S.selected.size ? "Terminar" : "Seleccionar fotos"),
      el("button", { class: "btn small", onclick: () => safe(() => namePerson(per)) }, per.name ? "Cambiar nombre" : "Ponerle nombre"),
      el("button", { class: "btn small", onclick: () => safe(() => mergePerson(per)) }, per.kind ? "Es el mismo animal que…" : "Es la misma persona que…"),
      el("button", { class: "btn small ghost", onclick: () => safe(() => hidePerson(per)) }, per.hidden ? "Mostrar" : "Ocultar")),
      el("p", { class: "hint" }, "¿Hay fotos que no son de esta persona? Pulsa «Seleccionar fotos», toca esas fotos y luego «Mover a otra persona». También puedes mantener el dedo pulsado sobre una foto para empezar a seleccionar."));
  }

  if (S.view.kind === "revisar") return renderReview(v);
  if (S.view.kind === "papelera") return renderTrash(v);
  if (S.view.kind === "herramientas") return renderTools(v);
  if (S.view.kind === "albumes") return renderMyAlbums(v);
  if (S.view.kind === "mialbum") {
    const a = (S.myAlbums || []).find(([id]) => id === S.view.id);
    if (!a) return go({ kind: "albumes" });
    v.append(el("div", { class: "section-head" },
      el("button", { class: "btn ghost", onclick: () => go({ kind: "albumes" }) }, "← Álbumes"),
      el("h1", {}, a[1]),
      el("button", { class: "btn small", onclick: () => renameMyAlbum(a) }, "Cambiar nombre"),
      S.photos.length ? el("button", { class: "btn small", onclick: () => exportAlbum(a[1], S.photos.map((p) => p.id)) }, "Exportar") : null,
      el("button", { class: "btn small ghost", onclick: () => deleteMyAlbum(a) }, "Borrar álbum")));
    if (!S.photos.length) return v.append(el("p", { class: "muted", style: "margin-top:24px" }, "Este álbum está vacío. Selecciona fotos en cualquier vista y pulsa «Añadir a álbum»."));
  }
  if (S.view.kind === "privada") {
    const st = S.priv || {};
    if (!st.open) {
      return v.append(el("div", { class: "empty" }, bigIcon(ICON.lock),
        el("h2", {}, "Carpeta privada"),
        el("p", {}, st.has_pin
          ? "Escribe tu PIN para ver las fotos privadas."
          : "Guarda aquí las fotos que no quieres que se vean al enseñar la app. Primero crea un PIN de al menos 4 números."),
        el("button", { class: "btn primary", onclick: st.has_pin ? unlockPrivate : createPin }, st.has_pin ? "Abrir con PIN" : "Crear PIN")));
    }
    v.append(el("div", { class: "section-head" }, el("h1", {}, "Carpeta privada"),
      el("button", { class: "btn", onclick: () => safe(async () => { await invoke("private_lock"); await loadPhotos(); }) }, icon(ICON.lock), "Cerrar"),
      el("button", { class: "btn ghost", onclick: changePin }, "Cambiar PIN")));
    v.append(el("p", { class: "hint" }, "Estas fotos no aparecen en ninguna otra parte de App Fotos. Siguen en su carpeta de siempre (no se mueven). Al salir de la app, la carpeta se cierra sola."));
    if (!S.photos.length) return v.append(el("p", { class: "muted", style: "margin-top:24px" }, "Aún no hay fotos. Selecciona fotos en cualquier vista y pulsa «Privada»."));
  }
  if (S.view.kind === "videos") {
    v.append(el("div", { class: "section-head" },
      el("button", { class: "btn ghost", onclick: () => go({ kind: "albumes" }) }, "← Álbumes"),
      el("h1", {}, "Vídeos")));
    if (!S.photos.length) return v.append(el("div", { class: "empty" }, bigIcon(ICON.play), el("h2", {}, "Aún no tienes vídeos"),
      el("p", {}, "Aquí aparecerán todos tus vídeos, ordenados por fecha. Es solo una forma de verlos: no se mueven ni se copian.")));
  }
  if (S.view.kind === "favoritas") {
    v.append(el("div", { class: "section-head" },
      el("button", { class: "btn ghost", onclick: () => go({ kind: "albumes" }) }, "← Álbumes"),
      el("h1", {}, "Favoritas")));
    if (!S.photos.length) return v.append(el("div", { class: "empty" }, bigIcon(ICON.heart), el("h2", {}, "Aún no tienes favoritas"),
      el("p", {}, "Toca el corazón al ver una foto, o selecciona varias y pulsa «Favorita». Es solo una marca en el catálogo: la foto no se mueve ni se copia.")));
  }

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
      S.photos.length ? el("button", { class: "btn small", onclick: () => zipFlow(S.photos.map((p) => p.id)) }, "Comprimir a ZIP") : null,
      S.photos.length ? groupDelete(S.photos.map((p) => p.id), "Eliminar toda la carpeta") : null));
  }
  if (S.view.kind === "mapa-sel") {
    v.append(el("div", { class: "section-head" },
      el("button", { class: "btn ghost", onclick: () => { S.placesTab = "mapa"; go({ kind: "lugares" }); } }, "← Mapa"),
      el("h1", {}, S.view.title)));
  }
  if (S.view.kind === "recuerdo") {
    v.append(el("div", { class: "section-head wrap" },
      el("button", { class: "btn ghost", onclick: () => go({ kind: "fotos" }) }, "← Fotos"),
      el("h1", {}, S.view.title),
      S.view.sub ? el("span", { class: "muted" }, S.view.sub) : null,
      S.shown.length ? el("button", { class: "btn primary", onclick: () => startSlideshow(S.shown.length - 1, -1) }, icon(ICON.play), "Ver como presentación") : null));
  }
  if (S.view.kind === "fotos" && !$("search").value) {
    const mem = memories();
    if (mem.length) v.append(el("div", { class: "memories" }, ...mem.map((m) => el("button", {
      class: "memory", onclick: () => go({ kind: "recuerdo", day: m.day, from: m.from, to: m.to, title: m.title, sub: m.sub }),
    }, m.cover?.thumb ? el("img", { src: fileSrc(m.cover.thumb), alt: "", class: m.cover.rotation ? `rot${m.cover.rotation}` : false }) : null,
      el("span", {}, el("strong", {}, m.title), el("small", {}, `${m.sub} · ${m.count} foto${m.count > 1 ? "s" : ""}`))))));
  }
  if (S.photos.length) v.append(sortBar());

  if (!S.photos.length && S.view.kind === "fotos") {
    return v.append(el("div", { class: "empty" },
      el("img", { src: "img/logo-texto.png", alt: "App Fotos", class: "welcome-logo" }),
      el("h2", {}, "Tus fotos, sin moverlas de su sitio"),
      el("p", {}, isMobile()
        ? "Elige qué quieres ver: todo el teléfono, la tarjeta SD o carpetas como Cámara o WhatsApp. Las fotos no se mueven ni se copian para verlas."
        : "Elige una carpeta, un pendrive o un disco externo. App Fotos solo lee tus fotos: no las mueve, no las copia y no las cambia."),
      el("button", { class: "btn primary", onclick: pickFolder }, isMobile() ? "Elegir fotos del teléfono" : "Añadir carpeta o unidad"),
    ));
  }
  if (!S.shown.length) {
    if (S.contentWords?.length && S.content && S.content.done < S.content.total) {
      return v.append(el("div", { class: "empty" }, el("h2", {}, "Todavía estoy mirando tus fotos"),
        el("p", {}, `Para encontrar «${S.contentWords.join(", ")}» la app revisa qué sale en cada foto, sin internet. Llevo ${S.content.done} de ${S.content.total}. Vuelve a buscar en un rato.`)));
    }
    return v.append(el("div", { class: "empty" }, el("h2", {}, "No hay resultados"),
      el("p", {}, $("search").value ? "Prueba con otro nombre, un año (2025) o un mes (agosto 2025)." : "Esta unidad todavía no tiene fotos en el catálogo.")));
  }

  if (S.sortBy === "lugar") renderByPlace(v);
  else renderByDate(v);
}

/// «Un día como hoy»: fotos de este mismo día en años anteriores. Si ese año no
/// hay fotos justo hoy, las de esta semana (tres días antes y después).
/// Solo fotos con fecha fiable (de la cámara, del nombre o corregida a mano):
/// la «fecha del archivo» suele ser el día en que se copió, no el de la foto.
/// Se dejan fuera las capturas de pantalla.
const isScreenshot = (p) => /screenshot|captura|screen_shot|schermata/i.test(p.name || "");
const memoryOk = (p) => p.date && p.date_source !== "file" && !isScreenshot(p);
let memCache = { photos: null, day: "", list: [] };
function memories() {
  const now = new Date();
  const iso = (d) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
  if (memCache.photos === S.photos && memCache.day === iso(now)) return memCache.list;
  const byYear = new Map();
  for (const p of S.photos) {
    if (!memoryOk(p)) continue;
    const d = ymd(p.date);
    const y = Number(d.slice(0, 4));
    if (!y || y >= now.getFullYear()) continue;
    const same = new Date(y, now.getMonth(), now.getDate());
    const from = iso(new Date(y, now.getMonth(), now.getDate() - 3));
    const to = iso(new Date(y, now.getMonth(), now.getDate() + 3));
    if (d < from || d > to) continue;
    if (!byYear.has(y)) byYear.set(y, { day: iso(same), from, to, list: [] });
    byYear.get(y).list.push(p);
  }
  const list = [...byYear.entries()].sort((a, b) => b[0] - a[0]).map(([y, m]) => {
    const years = now.getFullYear() - y;
    const exact = m.list.filter((p) => ymd(p.date) === m.day);
    const l = exact.length ? exact : m.list;
    const ago = `hace ${years} año${years > 1 ? "s" : ""}`;
    const cover = l.find((p) => p.thumb && p.kind !== "video") || l.find((p) => p.thumb) || l[0];
    const sub = fmtDay.format(parseDate(`${m.day}T12:00:00`));
    return exact.length
      ? { day: m.day, count: l.length, cover, title: cap(ago), sub }
      : { from: m.from, to: m.to, count: l.length, cover, title: `Esta semana ${ago}`, sub: String(y) };
  });
  memCache = { photos: S.photos, day: iso(now), list };
  return list;
}

// ---------- presentación ----------
// Pasa las fotos solas, a pantalla completa y sin que se apague la pantalla.
// Los vídeos se ven enteros antes de pasar a la siguiente. Tocar la pantalla
// (o mover el ratón) enseña los botones: pausa, velocidad y salir.
const SPEEDS = [3, 5, 8, 12];
const SS = { on: false, paused: false, timer: null, hideT: null, wake: null, dir: 1,
  secs: SPEEDS.includes(Number(localStorage.getItem("pres-segundos"))) ? Number(localStorage.getItem("pres-segundos")) : 5 };
let slideTimer = null; // compatibilidad: «hay presentación» (lo miran el zoom y los clics)

function ssBar() {
  let bar = $("ss-bar");
  if (bar) return bar;
  bar = el("div", { id: "ss-bar", class: "ss-bar" },
    el("button", { class: "ss-btn", id: "ss-pause", onclick: (e) => { e.stopPropagation(); ssTogglePause(); } }),
    el("button", { class: "ss-btn", id: "ss-speed", title: "Cuánto tiempo se ve cada foto", onclick: (e) => { e.stopPropagation(); ssSpeed(); } }),
    el("button", { class: "ss-btn", id: "ss-exit", onclick: (e) => { e.stopPropagation(); closeViewer(); } }, icon("M19 6.4 17.6 5 12 10.6 6.4 5 5 6.4 10.6 12 5 17.6 6.4 19 12 13.4 17.6 19 19 17.6 13.4 12z"), "Salir"));
  $("viewer").append(bar);
  return bar;
}
function ssRenderBar() {
  ssBar();
  $("ss-pause").replaceChildren(icon(SS.paused ? ICON.play : "M6 19h4V5H6v14zm8-14v14h4V5h-4z"), SS.paused ? "Seguir" : "Pausa");
  $("ss-speed").replaceChildren(icon("M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20zm0 18a8 8 0 1 1 0-16 8 8 0 0 1 0 16zm.5-13H11v6l5.2 3.2.8-1.3-4.5-2.7V7z"), `${SS.secs} s`);
}
function ssShowControls() {
  if (!SS.on) return;
  $("viewer").classList.add("ss-controls");
  clearTimeout(SS.hideT);
  SS.hideT = setTimeout(() => { if (!SS.paused) $("viewer").classList.remove("ss-controls"); }, 3000);
}
function ssTogglePause() {
  SS.paused = !SS.paused;
  const v = $("v-media").querySelector("video");
  if (v) { try { SS.paused ? v.pause() : v.play(); } catch {} }
  ssRenderBar();
  ssShowControls();
  ssSchedule();
}
function ssSpeed() {
  SS.secs = SPEEDS[(SPEEDS.indexOf(SS.secs) + 1) % SPEEDS.length];
  try { localStorage.setItem("pres-segundos", String(SS.secs)); } catch {}
  ssRenderBar();
  ssShowControls();
  ssSchedule();
}
/// Programa el paso a la siguiente foto (o espera a que acabe el vídeo).
function ssSchedule() {
  clearTimeout(SS.timer);
  if (!SS.on || SS.paused) return;
  const p = S.shown[S.viewerIndex];
  const v = $("v-media").querySelector("video");
  if (p?.kind === "video" && v) {
    v.loop = false;
    // Si el teléfono no deja reproducir con sonido sin tocar la pantalla, sin sonido.
    try { v.play()?.catch(() => { v.muted = true; v.play()?.catch(() => {}); }); } catch {}
    v.onended = () => ssAdvance();
    v.onerror = () => ssAdvance();
    // Si el vídeo no se puede reproducir, no quedarse parado.
    SS.timer = setTimeout(() => { if (v.paused && !SS.paused && (v.currentTime || 0) === 0) ssAdvance(); }, 4000);
    return;
  }
  SS.timer = setTimeout(ssAdvance, SS.secs * 1000);
}
/// Carga la foto siguiente antes de enseñarla, para que no se vea en negro.
async function ssPreload(j) {
  const p = S.shown[j];
  if (!p || p.kind === "video") return;
  const path = await invoke("original_path", { photoId: p.id }).catch(() => null);
  if (!path) return;
  const im = new Image();
  im.src = fileSrc(path);
  await Promise.race([im.decode().catch(() => {}), new Promise((r) => setTimeout(r, 4000))]);
}
async function ssAdvance() {
  if (!SS.on || SS.paused || $("viewer").hidden) return;
  clearTimeout(SS.timer);
  const n = S.shown.length;
  let j = S.viewerIndex + SS.dir;
  if (j < 0 || j >= n) j = SS.dir > 0 ? 0 : n - 1; // al terminar, vuelve a empezar
  await ssPreload(j);
  if (!SS.on || SS.paused || $("viewer").hidden) return;
  S.viewerIndex = j;
  await showCurrent();
}
async function ssWakeLock(on) {
  try {
    if (on && navigator.wakeLock && !SS.wake) {
      SS.wake = await navigator.wakeLock.request("screen");
      SS.wake.addEventListener?.("release", () => { SS.wake = null; });
    } else if (!on && SS.wake) { await SS.wake.release(); SS.wake = null; }
  } catch { SS.wake = null; }
}
function ssDevice(on) {
  try { Android?.presentation?.(on); } catch {}
  if (!isMobile()) invoke("set_fullscreen", { on }).catch(() => {});
  ssWakeLock(on);
}
/// `dir` = 1 en el orden de la pantalla; -1 al revés (de la más antigua a la más nueva).
async function startSlideshow(from = 0, dir = 1) {
  if (!S.shown.length) return;
  SS.on = true; SS.paused = false; SS.dir = dir;
  slideTimer = true;
  $("viewer").classList.add("slideshow");
  $("viewer").classList.remove("with-info");
  ssRenderBar();
  ssDevice(true);
  await openViewer(from);
  ssShowControls();
}
function stopSlideshow() {
  if (!SS.on) return;
  SS.on = false; SS.paused = false;
  slideTimer = null;
  clearTimeout(SS.timer); clearTimeout(SS.hideT);
  $("viewer").classList.remove("slideshow", "ss-controls");
  ssDevice(false);
}
document.addEventListener("visibilitychange", () => { if (!document.hidden && SS.on) ssWakeLock(true); });
$("viewer").addEventListener("mousemove", () => { if (SS.on && !isMobile()) ssShowControls(); });

function sortBar(onlySelectAll = false) {
  const b = (id, label) => el("button", {
    class: `seg${S.sortBy === id ? " on" : ""}`,
    onclick: () => { S.sortBy = id; try { localStorage.setItem("ordenar", id); } catch {} loadPhotos(); },
  }, label);
  return el("div", { class: "sortbar" }, ...(onlySelectAll ? [] : [el("span", { class: "muted" }, "Ordenar por"), b("fecha", "Fecha"), b("lugar", "Lugar")]),
    el("span", { class: "grow" }),
    el("button", { class: "btn small", title: "Ver las fotos una tras otra, a pantalla completa", onclick: () => startSlideshow(0) },
      icon(ICON.play), "Presentación"),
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
// Se dibuja por tandas: primero lo que se ve y, al bajar, el resto. Con miles
// de fotos, crear todas las miniaturas de golpe dejaba la app parada.
let moreObserver = null;
const CHUNK = 300;
function renderByDate(v, onDay) {
  if (moreObserver) { moreObserver.disconnect(); moreObserver = null; }
  const main = $("main");
  const keepScroll = main.scrollTop;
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
  const list = S.shown;
  let i = 0, sentinel = null;
  const one = (p, i) => {
    const d = parseDate(p.date);
    const mKey = d ? `${d.getFullYear()}-${d.getMonth()}` : "sin";
    const dKey = ymd(p.date) || "sin";
    if (mKey !== month) {
      month = mKey;
      const mIds = byMonth.get(mKey);
      monthEl = el("section", { class: "month" },
        el("h2", {}, groupCheck(mIds, "Seleccionar todo el mes"), d ? `${cap(MESES[d.getMonth()])}${LANG === "it" ? "" : " de"} ${d.getFullYear()}` : "Sin fecha",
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
  };
  const more = () => {
    if (S.shown !== list) return;  // la vista ya cambió
    if (sentinel) { moreObserver?.unobserve(sentinel); sentinel.remove(); sentinel = null; }
    const end = Math.min(list.length, i + CHUNK);
    for (; i < end; i++) one(list[i], i);
    if (i < list.length) {
      sentinel = el("div", { class: "more", "aria-hidden": "true" });
      v.append(sentinel);
      moreObserver?.observe(sentinel);
    } else if (moreObserver) { moreObserver.disconnect(); moreObserver = null; }
  };
  more();
  if (i < list.length) {
    // Al volver a dibujar (p. ej. tras añadir fotos), se mantiene dónde estabas.
    while (i < list.length && keepScroll && main.scrollHeight < keepScroll + main.clientHeight * 2) more();
    moreObserver = new IntersectionObserver((es) => { if (es.some((e) => e.isIntersecting)) more(); },
      { root: main, rootMargin: "1200px 0px" });
    if (sentinel) moreObserver.observe(sentinel);
  }
  if (keepScroll) main.scrollTop = keepScroll;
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
function placesTabs() {
  const b = (id, label) => el("button", { class: `seg${(S.placesTab || "lista") === id ? " on" : ""}`,
    onclick: () => { S.placesTab = id; loadPhotos(); } }, label);
  return el("div", { class: "sortbar" }, b("lista", "Álbumes de viajes"), b("mapa", "Mapa"));
}

// ---------- mapa sin conexión ----------
function renderMap(v) {
  v.append(el("div", { class: "section-head" }, el("h1", {}, "Lugares")), placesTabs());
  const P = S.mapPhotos || [];
  if (!P.length) return v.append(el("p", { class: "muted" }, "Ninguna foto tiene ubicación GPS todavía."));
  const NS = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(NS, "svg");
  svg.classList.add("map");
  const land = document.createElementNS(NS, "path");
  land.setAttribute("d", window.WORLD_PATH || "");
  land.setAttribute("class", "land");
  const dots = document.createElementNS(NS, "g");
  svg.append(land, dots);
  // Encuadre inicial: todas las fotos con margen.
  const xs = P.map((p) => p.lon + 180), ys = P.map((p) => 90 - p.lat);
  let x0 = Math.min(...xs), x1 = Math.max(...xs), y0 = Math.min(...ys), y1 = Math.max(...ys);
  const pad = Math.max(2, (x1 - x0) * 0.25, (y1 - y0) * 0.25);
  let vb = { x: x0 - pad, y: y0 - pad, w: x1 - x0 + 2 * pad, h: y1 - y0 + 2 * pad };
  const draw = () => {
    const box = svg.getBoundingClientRect();
    const ar = box.width && box.height ? box.width / box.height : 1.6;
    // Mantener proporción de la pantalla.
    if (vb.w / vb.h < ar) { const nw = vb.h * ar; vb.x -= (nw - vb.w) / 2; vb.w = nw; } else { const nh = vb.w / ar; vb.y -= (nh - vb.h) / 2; vb.h = nh; }
    vb.w = Math.min(vb.w, 400); vb.h = Math.min(vb.h, 250);
    svg.setAttribute("viewBox", `${vb.x} ${vb.y} ${vb.w} ${vb.h}`);
    land.setAttribute("stroke-width", vb.w / 800);
    const cell = vb.w / 18;
    const groups = new Map();
    for (const p of P) {
      const x = p.lon + 180, y = 90 - p.lat;
      const k = `${Math.floor(x / cell)}|${Math.floor(y / cell)}`;
      if (!groups.has(k)) groups.set(k, { xs: 0, ys: 0, list: [] });
      const g = groups.get(k); g.xs += x; g.ys += y; g.list.push(p);
    }
    dots.replaceChildren();
    for (const g of groups.values()) {
      const cx = g.xs / g.list.length, cy = g.ys / g.list.length;
      const rr = (vb.w / 70) * (1 + Math.min(1.2, Math.log10(g.list.length)));
      const c = document.createElementNS(NS, "g");
      c.setAttribute("class", "dot");
      const circ = document.createElementNS(NS, "circle");
      circ.setAttribute("cx", cx); circ.setAttribute("cy", cy); circ.setAttribute("r", rr);
      const t = document.createElementNS(NS, "text");
      t.setAttribute("x", cx); t.setAttribute("y", cy); t.setAttribute("font-size", rr * 0.9);
      t.textContent = g.list.length;
      c.append(circ, t);
      const places = [...new Set(g.list.map((p) => p.place).filter(Boolean))];
      c.addEventListener("click", (e) => { e.stopPropagation(); go({ kind: "mapa-sel", ids: g.list.map((p) => p.id), title: places.slice(0, 3).join(", ") || "Fotos en el mapa" }); });
      dots.append(c);
    }
  };
  const zoom = (f, cx, cy) => {
    cx ??= vb.x + vb.w / 2; cy ??= vb.y + vb.h / 2;
    const nw = Math.max(0.05, Math.min(400, vb.w * f)), nh = vb.h * (nw / vb.w);
    vb = { x: cx - (cx - vb.x) * (nw / vb.w), y: cy - (cy - vb.y) * (nh / vb.h), w: nw, h: nh };
    draw();
  };
  const toMap = (e) => { const b = svg.getBoundingClientRect(); return [vb.x + ((e.clientX - b.left) / b.width) * vb.w, vb.y + ((e.clientY - b.top) / b.height) * vb.h]; };
  svg.addEventListener("wheel", (e) => { e.preventDefault(); const [x, y] = toMap(e); zoom(e.deltaY > 0 ? 1.25 : 0.8, x, y); }, { passive: false });
  // Arrastrar y pellizcar.
  const ptrs = new Map(); let lastDist = 0;
  svg.addEventListener("pointerdown", (e) => { ptrs.set(e.pointerId, e); svg.setPointerCapture(e.pointerId); });
  svg.addEventListener("pointermove", (e) => {
    const prev = ptrs.get(e.pointerId); if (!prev) return;
    const b = svg.getBoundingClientRect();
    if (ptrs.size === 1) {
      vb.x -= ((e.clientX - prev.clientX) / b.width) * vb.w;
      vb.y -= ((e.clientY - prev.clientY) / b.height) * vb.h;
      ptrs.set(e.pointerId, e); draw();
    } else if (ptrs.size === 2) {
      ptrs.set(e.pointerId, e);
      const [a, c] = [...ptrs.values()];
      const d = Math.hypot(a.clientX - c.clientX, a.clientY - c.clientY);
      if (lastDist) { const [mx, my] = toMap({ clientX: (a.clientX + c.clientX) / 2, clientY: (a.clientY + c.clientY) / 2 }); zoom(lastDist / d, mx, my); }
      lastDist = d;
    }
  });
  const up = (e) => { ptrs.delete(e.pointerId); lastDist = 0; };
  svg.addEventListener("pointerup", up); svg.addEventListener("pointercancel", up);
  const wrap = el("div", { class: "map-wrap" }, svg,
    el("div", { class: "map-zoom" },
      el("button", { class: "btn", onclick: () => zoom(0.6) }, "+"),
      el("button", { class: "btn", onclick: () => zoom(1.6) }, "−")));
  v.append(wrap, el("p", { class: "hint" }, `${P.length} fotos con GPS. Toca un círculo para verlas. Mapa sin conexión: solo países y costas.`));
  requestAnimationFrame(draw);
}

function renderAlbums(v) {
  const A = S.places.albums;
  if (S.placesTab === "mapa") return renderMap(v);
  v.append(el("div", { class: "section-head" }, el("h1", {}, "Lugares")), placesTabs(),
    el("p", { class: "muted" }, "Álbumes creados con el GPS de tus fotos y una base de lugares sin conexión. Son solo una forma de verlas: las fotos no se mueven ni se copian."));
  if (!A.length) return v.append(el("div", { class: "empty" }, bigIcon(ICON.pin), el("h2", {}, "Aún no hay lugares"),
    el("p", {}, "Cuando añadas fotos con ubicación GPS aparecerán aquí agrupadas por viaje.")));
  // Un sitio con muchas visitas sale una sola vez; dentro, sus visitas por fecha.
  const groups = placeGroups();
  v.append(el("div", { class: "cards" }, groups.map(([name, list]) => list.length === 1 ? albumCard(list[0]) : (() => {
    const total = list.reduce((n, a) => n + a.count, 0);
    const c = list[0];
    return el("button", { class: "card", onclick: () => go({ kind: "lugar", name }) },
      el("div", { class: "cover" }, c.cover ? el("img", { src: fileSrc(c.cover), loading: "lazy", alt: "", class: c.cover_rotation ? `rot${c.cover_rotation}` : false }) : bigIcon(ICON.pin)),
      el("div", { class: "card-title" }, name),
      el("div", { class: "card-sub" }, `${list.length} visitas · ${total} fotos`));
  })())));
}
const placeOf = (a) => a.name.split(" · ")[0].trim();
function placeGroups() {
  const m = new Map();
  for (const a of S.places.albums) {
    const k = placeOf(a);
    if (!m.has(k)) m.set(k, []);
    m.get(k).push(a);
  }
  for (const list of m.values()) list.sort((x, y) => (y.start || "").localeCompare(x.start || ""));
  // Los sitios más recientes primero.
  return [...m.entries()].sort((x, y) => (y[1][0].start || "").localeCompare(x[1][0].start || ""));
}
function renderPlace(v) {
  const list = (placeGroups().find(([n]) => n === S.view.name) || [, []])[1];
  v.append(el("div", { class: "section-head" },
    el("button", { class: "btn ghost", onclick: () => go({ kind: "lugares" }) }, "← Lugares"),
    el("h1", {}, S.view.name)),
    el("p", { class: "muted" }, `${list.length} visitas, de la más reciente a la más antigua. Toca una para ver sus fotos.`));
  if (!list.length) return;
  v.append(el("div", { class: "cards" }, list.map(albumCard)));
}
function albumCard(a) {
  const sugCount = new Map();
  for (const [x] of S.places.suggestions) sugCount.set(x, (sugCount.get(x) || 0) + 1);
  return el("button", { class: "card", onclick: () => go({ kind: "album", id: a.id }) },
    el("div", { class: "cover" }, a.cover ? el("img", { src: fileSrc(a.cover), loading: "lazy", alt: "", class: a.cover_rotation ? `rot${a.cover_rotation}` : false }) : bigIcon(ICON.pin)),
    el("div", { class: "card-title" }, a.name),
    el("div", { class: "card-sub" }, `${a.count} foto${a.count === 1 ? "" : "s"}`,
      sugCount.get(a.id) ? el("span", { class: "pill" }, `${sugCount.get(a.id)} sugerida${sugCount.get(a.id) > 1 ? "s" : ""}`) : null));
}

function renderAlbum(v) {
  const a = S.places.albums.find((x) => x.id === S.view.id);
  if (!a) return v.append(el("p", { class: "muted" }, "Este álbum ya no existe."), el("button", { class: "btn", onclick: () => go({ kind: "lugares" }) }, "Volver a Lugares"));
  v.append(el("div", { class: "section-head" },
    (() => {
      const many = S.places.albums.filter((x) => placeOf(x) === placeOf(a)).length > 1;
      return many
        ? el("button", { class: "btn ghost", onclick: () => go({ kind: "lugar", name: placeOf(a) }) }, `← ${placeOf(a)}`)
        : el("button", { class: "btn ghost", onclick: () => go({ kind: "lugares" }) }, "← Lugares");
    })(),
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
  const chosen = () => F.filter((f) => S.folderSel.has(key(f)));
  const btnView = el("button", { class: "btn primary", onclick: () => openFolders(chosen()) });
  const btnDel = el("button", { class: "btn danger-ghost", onclick: async () => {
    const list = chosen().filter((f) => f.connected);
    if (!list.length) return toast("Esas fotos están en una unidad desconectada.");
    const total = list.reduce((n, f) => n + f.count, 0);
    const ids = await invoke("folder_file_ids", { folders: list.map((f) => [f.volume_id, f.folder]), photoIds: null });
    if (await deleteFlow([], ids, total)) { S.folderSel.clear(); S.folders = await invoke("folders"); renderView(); }
  } }, icon("M6 19a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2V7H6v12zM19 4h-3.5l-1-1h-5l-1 1H5v2h14V4z"), el("span", { class: "lbl-del" }, "Eliminar"));
  const refresh = () => {
    const n = chosen().length;
    btnView.disabled = n === 0;
    btnView.textContent = n > 1 ? `Ver las ${n} carpetas juntas` : n === 1 ? "Ver la carpeta" : "Selecciona una o varias carpetas";
    btnDel.hidden = n === 0;
  };
  v.append(el("div", { class: "section-head" }, el("h1", {}, "Carpetas"), el("div", { class: "head-actions" }, btnView, btnDel)),
    el("p", { class: "muted" }, "Pulsa «Seleccionar» en una o varias carpetas (por ejemplo Cámara y WhatsApp) para verlas juntas, ordenadas por fecha o por lugar."));
  if (!F.length) return v.append(el("p", { class: "muted" }, "Aún no hay carpetas. Pulsa «Añadir carpeta o unidad»."));
  let vol = null;
  for (const f of F) {
    if (f.volume_label !== vol) {
      vol = f.volume_label;
      v.append(el("h2", { class: "vol-head" }, f.volume_label, f.connected ? null : el("span", { class: "approx" }, " · Unidad desconectada")));
    }
    const row = el("div", { class: "folder-row" });
    const sel = el("button", { class: "btn small sel-toggle" });
    const paint = () => {
      const on = S.folderSel.has(key(f));
      row.classList.toggle("on", on);
      sel.classList.toggle("on", on);
      sel.replaceChildren(...(on ? [icon("M9 16.2 4.8 12l-1.4 1.4L9 19 21 7l-1.4-1.4L9 16.2z"), "Seleccionada"] : ["Seleccionar"]));
    };
    sel.addEventListener("click", () => { if (S.folderSel.has(key(f))) S.folderSel.delete(key(f)); else S.folderSel.add(key(f)); paint(); refresh(); });
    row.append(
      el("button", { class: "fopen", onclick: () => openFolders([f]), title: "Abrir" },
        el("div", { class: "fthumb" }, f.cover ? el("img", { src: fileSrc(f.cover), loading: "lazy", alt: "" }) : icon(ICON.folder)),
        el("div", { class: "grow" },
          el("div", { class: "fname" }, f.folder.split("/").pop() || f.volume_label),
          el("div", { class: "fcount" }, `${f.count} foto${f.count === 1 ? "" : "s"}`,
            f.folder.includes("/") ? ` · ${f.folder.split("/").slice(-2, -1)[0]}` : ""),
          el("div", { class: "fpath" }, f.full_path))),
      sel);
    paint();
    v.append(row);
  }
  if (isMobile()) v.append(el("div", { class: "more-folders" },
    el("p", { class: "muted" }, "¿Faltan carpetas? Añade todo el teléfono o la tarjeta SD: se verán todas las carpetas con fotos."),
    el("button", { class: "btn", onclick: () => safe(pickMobile) }, "Añadir más carpetas")));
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
    "data-tab": id,
    onclick: () => { S.reviewTab = id; loadPhotos(); },
  }, `${label} (${n})`);
  const sp = S.space?.report;
  v.append(
    el("div", { class: "section-head" }, el("h1", {}, "Revisar y liberar espacio")),
    el("p", { class: "muted" }, "Nada se borra solo. Tú eliges qué eliminar y la app siempre te pide confirmación."),
    el("div", { class: "tabs" },
      tab("espacio", "Espacio", sp ? fmtSize(sp.duplicates_bytes + sp.blurry_bytes + sp.screenshots_bytes) : "–"),
      tab("duplicadas", "Duplicadas", R.duplicates.length),
      tab("parecidas", "Parecidas", (S.similar || []).length),
      tab("borrosas", "Borrosas", R.blurry.length),
      tab("capturas", "Capturas de pantalla", sp ? sp.screenshots_count : 0),
      tab("videos", "Vídeos grandes", sp ? sp.big_videos.length : 0),
      tab("documentos", "Documentos", S.docIds ? S.docIds.length : "…"),
      isMobile() ? tab("enpc", "Ya en el ordenador", (S.sentIds || []).length) : null),
  );
  if (S.reviewTab === "espacio") return renderSpace(v);
  if (["capturas", "videos", "enpc", "documentos"].includes(S.reviewTab)) {
    const isCap = S.reviewTab === "capturas";
    const txt = {
      capturas: ["Muchas capturas son útiles, así que nunca se borran solas. Toca las que ya no necesites para seleccionarlas y pulsa «Eliminar».", "No hay capturas de pantalla."],
      videos: ["Vídeos de más de 100 MB, del más grande al más pequeño. Selecciona los que quieras eliminar o mover a otra unidad.", "No hay vídeos grandes."],
      documentos: ["Fotos que parecen tickets, papeles o documentos, detectadas automáticamente (puede equivocarse). Selecciona para añadirlas a un álbum, comprimirlas o eliminarlas.", "No se han encontrado fotos de documentos."],
      enpc: ["Estas fotos ya tienen una copia en tu ordenador. Si necesitas espacio, selecciona las que quieras quitar del teléfono y pulsa «Eliminar».", "Todavía no has enviado fotos al ordenador."],
    }[S.reviewTab];
    v.append(el("p", { class: "hint" }, txt[0]));
    if (!S.shown.length) return v.append(el("p", { class: "muted", style: "margin-top:24px" }, txt[1]));
    v.classList.add("selecting");
    v.append(sortBar(true));
    const grid = el("div", { class: "grid" });
    S.shown.forEach((p, i) => grid.append(el("div", { class: "blur-item" }, tile(p, i), el("span", { class: "muted small" }, fmtSize(p.size)))));
    return v.append(grid);
  }
  if (S.reviewTab === "parecidas") {
    const G = S.similarGroups || [];
    v.append(el("p", { class: "hint" }, "Fotos casi iguales: la misma foto guardada varias veces (por ejemplo, la original y la que reduce WhatsApp o Google Fotos, una editada o en otro formato) y ráfagas hechas en pocos segundos. La app propone conservar la primera de cada grupo. Nada se borra solo: tú eliges."));
    if (!G.length) return v.append(el("p", { class: "muted", style: "margin-top:24px" }, "No hay fotos parecidas. Si acabas de añadir fotos, la app aún puede estar mirándolas."));
    v.classList.add("selecting");
    let i = 0;
    for (const g of G) {
      const isVersion = g.kind === "version";
      const rest = g.slice(1).map((p) => p.id);
      const res = (p) => (p.width && p.height ? `${p.width} × ${p.height}` : "");
      const grid = el("div", { class: "grid" }, g.map((p, k) => {
        const t = tile(p, i++);
        if (isVersion) {
          const info = [res(p), p.size ? fmtSize(p.size) : ""].filter(Boolean).join(" · ");
          return el("div", { class: "blur-item" }, t, el("span", { class: "muted small" }, k === 0 ? `Mejor calidad${info ? ` · ${info}` : ""}` : info));
        }
        return k === 0 ? el("div", { class: "blur-item" }, t, el("span", { class: "muted small" }, "La más nítida")) : t;
      }));
      v.append(el("div", { class: "similar-group" },
        el("div", { class: "sortbar" },
          el("strong", {}, isVersion ? `La misma foto, ${g.length} versiones` : `${g.length} fotos parecidas`), el("span", { class: "muted" }, g[0].date ? cap(fmtDay.format(parseDate(g[0].date))) : ""),
          el("span", { class: "grow" }),
          el("button", { class: "btn small", onclick: () => { rest.forEach((id) => S.selected.add(id)); updateSelection(); toast("Seleccionadas. Revisa y pulsa «Eliminar» arriba si quieres quitarlas."); } }, isVersion ? "Seleccionar las de peor calidad" : "Seleccionar todas menos la primera"),
          el("button", { class: "btn small ghost", onclick: () => safe(async () => { await invoke("similar_ok", { photoIds: g.map((p) => p.id) }); await loadPhotos(); toast("Quitadas de la lista. Las fotos no se han tocado."); }) }, isVersion ? "No son la misma" : "Están bien")),
        grid));
    }
    return;
  }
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
      isMobile() ? null : el("button", { class: "btn small", disabled: !l.connected, onclick: () => safe(() => invoke("reveal", { path: l.full_path })) },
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
  S.selectMode = false;
  S.selected.clear();
  updateSelection();
}
function updateSelection() {
  const n = S.selected.size;
  $("selbar").hidden = n === 0;
  $("sel-count").textContent = window.innerWidth <= 700 ? String(n) : n === 1 ? "1 seleccionada" : `${n} seleccionadas`;
  $("sel-album").querySelector(".lbl").textContent = S.view.kind === "mialbum" ? "Quitar del álbum" : S.view.kind === "persona" ? "Otra persona" : "Añadir a álbum";
  $("sel-private").querySelector(".lbl").textContent = S.view.kind === "privada" ? "Sacar de privada" : "Privada";
  $("view").classList.toggle("selecting", n > 0 || !!S.selectMode);
  const inPerson = S.view.kind === "persona";
  $("sel-move").hidden = inPerson;
  const pm = $("person-move");
  pm.hidden = !(inPerson && n > 0);
  pm.querySelector(".lbl").textContent = n === 1 ? "Mover a otra persona (1 foto)" : `Mover a otra persona (${n} fotos)`;
  const ps = $("person-select");
  if (ps) {
    const on = S.selectMode || n > 0;
    ps.textContent = on ? "Terminar" : "Seleccionar fotos";
    ps.classList.toggle("primary", !on);
  }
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
  const mob = isMobile();
  const paras = [
    mob
      ? [`Se moverá${pv.files > 1 ? "n" : ""} ${pv.files} archivo${pv.files > 1 ? "s" : ""} a la Papelera de App Fotos. Podrás recuperarlo${pv.files > 1 ? "s" : ""} durante 30 días; después se borra${pv.files > 1 ? "n" : ""} solo${pv.files > 1 ? "s" : ""}.`]
      : [`Se enviará${pv.files > 1 ? "n" : ""} ${pv.files} archivo${pv.files > 1 ? "s" : ""} a la Papelera de reciclaje. Podrás recuperarlo${pv.files > 1 ? "s" : ""} desde allí.`],
    photoIds.length && pv.files > photoIds.length ? ["Algunas fotos están guardadas en más de un sitio: se eliminarán todas sus copias."] : null,
    pv.removable && !mob ? [`Atención: ${pv.removable} de ellos están en un pendrive o disco externo. Windows no tiene Papelera ahí, así que se borrarán definitivamente.`, "warn-text"] : null,
    pv.offline ? [`${pv.offline} copia${pv.offline > 1 ? "s están" : " está"} en una unidad desconectada y no se eliminará${pv.offline > 1 ? "n" : ""} ahora.`] : null,
  ];
  const ok = await confirmDialog(`¿Eliminar ${what}?`, paras, pv.removable && !mob ? "Eliminar definitivamente" : "Mover a la Papelera");
  if (!ok) return false;
  const before = mob ? await pathsOf(photoIds, fileIds) : [];
  const rep = await invoke("delete_items", { photoIds, fileIds }).catch((e) => { toast(String(e)); return null; });
  mediaScan(before);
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
    onclick: () => {
      if (t._long) { t._long = false; return; }
      if (S.selected.size || S.selectMode) toggleSelect(p.id); else if (i >= 0) openViewer(i);
    },
    oncontextmenu: (e) => e.preventDefault(),
    onkeydown: (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); t.click(); } },
  });
  longPress(t, () => { t._long = true; if (!S.selected.has(p.id)) toggleSelect(p.id); if (navigator.vibrate) navigator.vibrate(30); });
  t.append(el("button", {
    class: "check", title: "Seleccionar", "aria-label": "Seleccionar",
    onclick: (e) => { e.stopPropagation(); if (t._long) { t._long = false; return; } toggleSelect(p.id); },
  }, icon("M9 16.2 4.8 12l-1.4 1.4L9 19 21 7l-1.4-1.4z")));
  if (p.thumb) {
    t.append(el("img", { src: fileSrc(p.thumb), loading: "lazy", alt: p.name, class: p.rotation ? `rot${p.rotation}` : false }));
    if (p.kind !== "video" && !p.offline) hiRes.watch(t, p);
  }
  else t.append(el("div", { class: "noimg" }, p.kind === "video" ? "Vídeo" : "Sin vista previa", el("br"), p.name));
  const badges = el("div", { class: "badges" });
  if (p.date_approx) badges.append(el("span", { class: "badge", title: "Fecha aproximada" }, "≈ fecha"));
  if (p.offline) badges.append(el("span", { class: "badge", title: "Unidad desconectada" }, icon(ICON.off), "desconectada"));
  if (badges.childNodes.length) t.append(badges);
  if (p.kind === "video") t.append(el("span", { class: "badge play" }, icon(ICON.play)));
  if (p.favorite) t.append(el("span", { class: "fav-mark", title: "Favorita" }, icon(ICON.heart)));
  return t;
}

// Mantener pulsado (medio segundo) para seleccionar, sin mover el dedo.
function longPress(node, fn) {
  let timer = null, x = 0, y = 0;
  const stop = () => { clearTimeout(timer); timer = null; };
  node.addEventListener("pointerdown", (e) => {
    if (e.pointerType === "mouse" && e.button !== 0) return;
    node._long = false; x = e.clientX; y = e.clientY; stop();
    timer = setTimeout(() => { timer = null; fn(); }, 500);
  });
  node.addEventListener("pointermove", (e) => { if (timer && Math.hypot(e.clientX - x, e.clientY - y) > 10) stop(); });
  ["pointerup", "pointercancel", "pointerleave"].forEach((ev) => node.addEventListener(ev, stop));
  // Si el dedo se levanta tras la pulsación larga, que el clic no deshaga la selección.
  node.addEventListener("click", () => setTimeout(() => { node._long = false; }, 0), true);
}

// ---------- visor ----------
// ---------- ampliar la foto: pellizcar, doble toque/clic, rueda; deslizar para pasar ----------
// ---------- botón «Atrás» del teléfono ----------
// Android lo llama: devuelve true si la app ha vuelto atrás, false para salir.
window.appBack = () => {
  if (!$("confirm").hidden) { $("c-cancel").click(); return true; }
  if (!$("editor").hidden) { $("e-cancel").click(); return true; }
  if (!$("viewer").hidden) { closeViewer(); return true; }
  if (S.selected.size || S.selectMode) { clearSelection(); return true; }
  if ($("search").value) { $("search").value = ""; applySearch(); return true; }
  const prev = (S.hist || []).pop();
  if (prev) { go(prev, true); return true; }
  if (S.view.kind !== "fotos") { go({ kind: "fotos" }, true); return true; }
  return false;
};

// ---------- fotos grandes en la cuadrícula: el original en vez de la miniatura ----------
// Las miniaturas miden 360 px. Si se agrandan mucho (pellizcando) se verían
// borrosas, así que para las fotos que están en pantalla se carga el original.
const hiRes = (() => {
  const THUMB = 360;
  // La densidad de pantalla se cuenta como mucho x2: los móviles tienen x3 o más y
  // cargaban el original (varios MB) de cada foto visible, lo que iba muy lento.
  const need = () => (parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--row")) || 150) * Math.min(2, window.devicePixelRatio || 1) > THUMB * 1.15;
  const data = new WeakMap();
  const upgrade = async (t) => {
    const p = data.get(t);
    if (!p || t.dataset.hi || !need()) return;
    t.dataset.hi = "1";
    if (NEEDS_PREVIEW.test(p.name || "")) return;  // el visor web no los muestra
    const path = await invoke("original_path", { photoId: p.id }).catch(() => null);
    const img = t.querySelector("img");
    if (!path || !img) return;
    const big = new Image();
    big.onload = () => { img.src = big.src; };
    big.src = fileSrc(path);
  };
  const io = new IntersectionObserver((es) => es.forEach((e) => { if (e.isIntersecting) upgrade(e.target); }), { rootMargin: "200px" });
  return {
    watch(t, p) { data.set(t, p); io.observe(t); },
    // Tras cambiar el tamaño: mejora las que ya están a la vista.
    refresh() {
      if (!need()) return;
      document.querySelectorAll(".tile[data-id]").forEach((t) => {
        const r = t.getBoundingClientRect();
        if (r.bottom > -200 && r.top < window.innerHeight + 200) upgrade(t);
      });
    },
  };
})();

// ---------- pellizcar en la cuadrícula: fotos más grandes o más pequeñas ----------
const gridZoom = (() => {
  const root = document.documentElement;
  const base = () => parseFloat(getComputedStyle(root).getPropertyValue("--row")) || 150;
  const MIN = 56, MAX = 420;
  const set = (px, save) => {
    px = Math.round(Math.min(MAX, Math.max(MIN, px)));
    root.style.setProperty("--row", `${px}px`);
    if (save) { try { localStorage.setItem("tamFotos", String(px)); } catch {} hiRes.refresh(); }
  };
  try { const v = Number(localStorage.getItem("tamFotos")); if (v) set(v, false); } catch {}
  const main = $("main");
  let start = 0, startRow = 0;
  const dist = (t) => Math.hypot(t[0].clientX - t[1].clientX, t[0].clientY - t[1].clientY);
  main.addEventListener("touchstart", (e) => {
    if (e.touches.length === 2) { start = dist(e.touches); startRow = base(); }
  }, { passive: true });
  main.addEventListener("touchmove", (e) => {
    if (e.touches.length !== 2 || !start) return;
    e.preventDefault();
    set(startRow * (dist(e.touches) / start), false);
  }, { passive: false });
  main.addEventListener("touchend", (e) => {
    if (start && e.touches.length < 2) { start = 0; set(base(), true); }
  });
  // PC: Ctrl + rueda (o pellizcar en el panel táctil del portátil).
  main.addEventListener("wheel", (e) => {
    if (!e.ctrlKey) return;
    e.preventDefault();
    set(base() * Math.exp(-e.deltaY * 0.004), true);
  }, { passive: false });
  // Evita el zoom de toda la página con Ctrl + / Ctrl - en el PC.
  document.addEventListener("keydown", (e) => {
    if (!(e.ctrlKey || e.metaKey) || !$("viewer").hidden) return;
    if (e.key === "+" || e.key === "=") { e.preventDefault(); set(base() * 1.2, true); }
    else if (e.key === "-") { e.preventDefault(); set(base() / 1.2, true); }
    else if (e.key === "0") { e.preventDefault(); root.style.removeProperty("--row"); try { localStorage.removeItem("tamFotos"); } catch {} }
  });
  return { set };
})();

const zoom = (() => {
  let w = null, s = 1, tx = 0, ty = 0;
  const ptrs = new Map();
  let start = null, lastTap = 0;
  const apply = () => {
    if (!w) return;
    if (s <= 1.01) { s = 1; tx = 0; ty = 0; }
    const r = w.getBoundingClientRect(), mx = (r.width * (s - 1)) / 2, my = (r.height * (s - 1)) / 2;
    tx = Math.max(-mx, Math.min(mx, tx)); ty = Math.max(-my, Math.min(my, ty));
    w.style.transform = `translate(${tx}px, ${ty}px) scale(${s})`;
    $("v-media").classList.toggle("zoomed", s > 1);
  };
  // Ampliar manteniendo quieto el punto (cx, cy) de la pantalla.
  const zoomAt = (ns, cx, cy) => {
    ns = Math.max(1, Math.min(6, ns));
    const r = w.parentElement.getBoundingClientRect();
    const ox = cx - (r.left + r.width / 2), oy = cy - (r.top + r.height / 2);
    tx = ox - ((ox - tx) * ns) / s; ty = oy - ((oy - ty) * ns) / s; s = ns; apply();
  };
  const dist = () => { const [a, b] = [...ptrs.values()]; return Math.hypot(a.x - b.x, a.y - b.y); };
  const mid = () => { const [a, b] = [...ptrs.values()]; return [(a.x + b.x) / 2, (a.y + b.y) / 2]; };
  const media = $("v-media");
  media.addEventListener("wheel", (e) => { if (!w || SS.on) return; e.preventDefault(); zoomAt(s * (e.deltaY < 0 ? 1.2 : 1 / 1.2), e.clientX, e.clientY); }, { passive: false });
  media.addEventListener("dblclick", (e) => { if (!w || isMobile()) return; zoomAt(s > 1 ? 1 : 2.5, e.clientX, e.clientY); });
  media.addEventListener("pointerdown", (e) => {
    if (!w || e.target.closest("video")) return;
    ptrs.set(e.pointerId, { x: e.clientX, y: e.clientY });
    try { media.setPointerCapture(e.pointerId); } catch {}
    if (ptrs.size === 1) start = { x: e.clientX, y: e.clientY, tx, ty, t: Date.now() };
    if (ptrs.size === 2) start = { d: dist(), s, pinch: true };
  });
  media.addEventListener("pointermove", (e) => {
    if (!w || !ptrs.has(e.pointerId)) return;
    ptrs.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (ptrs.size === 2 && start?.pinch) { const [cx, cy] = mid(); zoomAt((start.s * dist()) / start.d, cx, cy); }
    else if (ptrs.size === 1 && start && !start.pinch && s > 1) { tx = start.tx + (e.clientX - start.x); ty = start.ty + (e.clientY - start.y); apply(); }
  });
  const end = (e) => {
    if (!ptrs.has(e.pointerId)) return;
    ptrs.delete(e.pointerId);
    if (ptrs.size === 0 && start && !start.pinch) {
      const dx = e.clientX - start.x, dy = e.clientY - start.y, quick = Date.now() - start.t < 300;
      if (s === 1 && Math.abs(dx) > 60 && Math.abs(dx) > 2 * Math.abs(dy)) step(dx < 0 ? 1 : -1);   // deslizar: otra foto
      else if (quick && Math.abs(dx) < 10 && Math.abs(dy) < 10 && e.pointerType === "touch") {      // doble toque
        if (Date.now() - lastTap < 300) { zoomAt(s > 1 ? 1 : 2.5, e.clientX, e.clientY); lastTap = 0; } else lastTap = Date.now();
      }
    }
    if (ptrs.size === 1) { const [p0] = ptrs.values(); start = { x: p0.x, y: p0.y, tx, ty, t: Date.now() }; }
    if (ptrs.size === 0) start = null;
  };
  media.addEventListener("pointerup", end);
  media.addEventListener("pointercancel", end);
  return {
    attach(el2) { w = el2; s = 1; tx = 0; ty = 0; ptrs.clear(); apply(); },
    detach() { w = null; s = 1; ptrs.clear(); $("v-media").classList.remove("zoomed"); },
  };
})();

async function openViewer(i) {
  S.viewerIndex = i;
  $("viewer").hidden = false;
  await showCurrent();
  $("v-close").focus();
}
function closeViewer() {
  zoom.detach();
  stopSlideshow();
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
  $("v-fav").classList.toggle("on", !!p.favorite);

  const media = $("v-media");
  zoom.detach();
  media.replaceChildren();
  const path = await invoke("original_path", { photoId: p.id }).catch(() => null);
  if (path && p.kind === "video") {
    media.append(el("video", { src: fileSrc(path), controls: true, autoplay: true }));
  } else if (path) {
    // HEIC, RAW…: primero la miniatura y, en cuanto está lista, la copia grande.
    const special = NEEDS_PREVIEW.test(p.name || "");
    // Se enseña al instante la miniatura y, cuando el original está cargado, se cambia.
    const quick = !special && p.thumb;
    const img = el("img", { src: special && p.thumb ? fileSrc(p.thumb) : special ? "" : quick ? fileSrc(p.thumb) : fileSrc(path), alt: p.name, class: [p.rotation ? `rot${p.rotation}` : "", quick ? "ph" : ""].join(" ").trim() || false });
    let tried = false;
    const usePreview = async () => {
      if (tried) return;
      tried = true;
      img.onerror = () => { if (p.thumb && img.dataset.fb !== "thumb") { img.dataset.fb = "thumb"; img.src = fileSrc(p.thumb); } };
      const big = await invoke("preview_path", { photoId: p.id }).catch(() => null);
      if (S.shown[S.viewerIndex] !== p) return;
      if (big) img.src = fileSrc(big);
      else if (p.thumb) img.src = fileSrc(p.thumb);
    };
    // Si el WebView no sabe mostrar el archivo (p. ej. una HEIC con nombre .jpg).
    if (quick) {
      const big = new Image();
      big.onload = () => { if (S.shown[S.viewerIndex] === p) { img.src = big.src; img.classList.remove("ph"); } };
      big.onerror = () => { img.classList.remove("ph"); usePreview(); };
      big.src = fileSrc(path);
    } else img.onerror = () => usePreview();
    if (special) usePreview();
    const wrap = el("div", { class: "zoomwrap" }, img);
    media.append(wrap);
    zoom.attach(wrap);
  } else {
    media.append(el("div", { class: "v-offline" },
      p.thumb ? el("img", { src: fileSrc(p.thumb), alt: p.name, class: p.rotation ? `rot${p.rotation}` : false }) : null,
      el("p", {}, "Unidad desconectada"),
      el("div", {}, "Conecta el pendrive o disco para ver la foto a tamaño completo.")));
  }
  // Precargar la siguiente
  const nx = S.shown[S.viewerIndex + 1];
  if (nx && nx.thumb) new Image().src = fileSrc(nx.thumb);
  // …y su original, para que al pasar ya esté listo.
  if (nx && nx.kind !== "video" && !NEEDS_PREVIEW.test(nx.name || "")) {
    invoke("original_path", { photoId: nx.id }).then((pp) => { if (pp) new Image().src = fileSrc(pp); }).catch(() => {});
  }

  renderInfo(p);
  if (SS.on) {
    const n = S.shown.length;
    $("v-title").textContent = `${SS.dir > 0 ? S.viewerIndex + 1 : n - S.viewerIndex} de ${n}`;
    ssSchedule();
  }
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

async function pathsOf(photoIds, fileIds = []) {
  const out = [];
  for (const id of photoIds) {
    const locs = await invoke("locations", { photoId: id }).catch(() => []);
    out.push(...locs.filter((l) => l.connected).map((l) => l.full_path));
  }
  // Para copias sueltas basta con la ruta que ya muestra el visor/Revisar.
  for (const fid of fileIds) {
    const all = [...(S.review?.duplicates || []).flatMap((g) => g.locations)];
    const l = all.find((x) => x.file_id === fid);
    if (l) out.push(l.full_path);
  }
  return out;
}

// ---------- miniaturas de vídeo (un fotograma, hecho aquí; el vídeo no se toca) ----------
const videoThumbQueue = [];
const videoThumbTried = new Set();
let videoThumbBusy = false;
function queueVideoThumbs(list) {
  for (const p of list) {
    // Vídeos, y fotos que la app no supo abrir pero el visor web sí (AVIF…).
    if (!p.thumb && !p.offline && !videoThumbTried.has(p.id) && (p.kind === "video" || (p.id > 0 && !NEEDS_PREVIEW.test(p.name || "")))) {
      videoThumbTried.add(p.id);
      videoThumbQueue.push(p);
    }
  }
  if (!videoThumbBusy) nextVideoThumb();
}
async function nextVideoThumb() {
  const p = videoThumbQueue.shift();
  if (!p) { videoThumbBusy = false; return; }
  videoThumbBusy = true;
  try {
    const path = await invoke("original_path", { photoId: p.id });
    if (path) {
      const shot = await (p.kind === "video" ? grabFrame(fileSrc(path)) : grabImage(fileSrc(path)));
      if (shot) {
        const thumb = await invoke("save_video_thumb", { photoId: p.id, jpeg: shot.bytes, width: shot.w, height: shot.h });
        p.thumb = thumb; p.width ??= shot.w; p.height ??= shot.h;
        document.querySelectorAll(`.tile[data-id="${p.id}"]`).forEach((t) => {
          const nt = tile(p, Number(S.shown.indexOf(p)));
          if (t.classList.contains("selected")) nt.classList.add("selected");
          t.replaceWith(nt);
        });
      }
    }
  } catch {}
  setTimeout(nextVideoThumb, 50);
}
function grabImage(src) {
  return new Promise((resolve) => {
    const im = new Image();
    im.crossOrigin = "anonymous";
    const to = setTimeout(() => resolve(null), 15000);
    im.onerror = () => { clearTimeout(to); resolve(null); };
    im.onload = () => {
      clearTimeout(to);
      try {
        const w = im.naturalWidth, h = im.naturalHeight;
        if (!w || !h) return resolve(null);
        const k = Math.min(1, 360 / Math.max(w, h));
        const c = document.createElement("canvas");
        c.width = Math.max(1, Math.round(w * k)); c.height = Math.max(1, Math.round(h * k));
        c.getContext("2d").drawImage(im, 0, 0, c.width, c.height);
        c.toBlob(async (b) => resolve(b ? { bytes: Array.from(new Uint8Array(await b.arrayBuffer())), w, h } : null), "image/jpeg", 0.8);
      } catch { resolve(null); }
    };
    im.src = src;
  });
}
function grabFrame(src) {
  return new Promise((resolve) => {
    const v = document.createElement("video");
    v.crossOrigin = "anonymous";
    v.muted = true; v.preload = "auto"; v.playsInline = true;
    const done = (r) => { clearTimeout(to); v.removeAttribute("src"); v.load(); resolve(r); };
    const to = setTimeout(() => done(null), 15000);
    v.onerror = () => done(null);
    v.onloadedmetadata = () => { v.currentTime = Math.min(1, (v.duration || 2) / 3); };
    v.onseeked = () => {
      try {
        const w = v.videoWidth, h = v.videoHeight;
        if (!w || !h) return done(null);
        const k = Math.min(1, 360 / Math.max(w, h));
        const c = document.createElement("canvas");
        c.width = Math.round(w * k); c.height = Math.round(h * k);
        c.getContext("2d").drawImage(v, 0, 0, c.width, c.height);
        c.toBlob(async (b) => {
          if (!b) return done(null);
          done({ bytes: Array.from(new Uint8Array(await b.arrayBuffer())), w, h });
        }, "image/jpeg", 0.8);
      } catch { done(null); }
    };
    v.src = src;
  });
}

// ---------- copia de seguridad (copia, nunca mueve) ----------
// Copia cada foto una sola vez a «AppFotos Copia» (por año y mes). Puede ser
// automática: cada vez que se conecta ese pendrive o disco (aunque Windows le
// dé otra letra), la app copia sola lo nuevo. Nunca borra ni mueve nada.
const sinceText = (isoStr) => {
  if (!isoStr) return "aún no se ha hecho";
  const d = parseDate(isoStr);
  const days = Math.floor((Date.now() - d.getTime()) / 86400000);
  if (days <= 0) return `hoy a las ${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
  if (days === 1) return "ayer";
  return `hace ${days} días`;
};
async function loadAutoTargets() {
  S.autoTargets = await invoke("backup_auto_list").catch(() => []);
  return S.autoTargets;
}
async function backupFlow() {
  await loadOverview();
  const targets = await loadAutoTargets();
  const isAuto = (path) => targets.some((t) => t.dest && t.dest === path);
  const items = [];
  // Primero, los destinos automáticos conectados (aunque no estén en el catálogo).
  for (const t of targets.filter((t) => t.dest)) {
    items.push({ icon: isMobile() ? ICON.sd : ICON.usb, label: t.label, sub: `Copia automática · última: ${sinceText(t.last)}`, value: t.dest });
  }
  for (const v of S.volumes.filter((v) => v.connected && (v.removable || isMobile()))) {
    if (items.some((i) => i.value === v.mount_root)) continue;
    items.push({ icon: isMobile() ? (v.removable ? ICON.sd : ICON.phone) : ICON.usb, label: v.label, sub: v.mount_root, value: v.mount_root });
  }
  if (!isMobile()) {
    for (const d of S.newRemovable || []) {
      if (items.some((i) => i.value === d.mount_root)) continue;
      items.push({ icon: ICON.usb, label: d.label, sub: d.mount_root, value: d.mount_root });
    }
    items.push({ icon: ICON.folder, label: "Otra carpeta…", sub: "Elegir en el ordenador", value: "__pick" });
  }
  const off = targets.filter((t) => !t.dest);
  const hint = "Se copia cada foto una sola vez en la carpeta «AppFotos Copia», ordenada por año y mes. Las próximas veces solo se copia lo nuevo. Tus fotos originales no se mueven ni se borran."
    + (off.length ? ` Copia automática también en: ${off.map((t) => `«${t.label}» (no conectado; última: ${sinceText(t.last)})`).join(", ")}.` : "");
  if (!items.length) return confirmDialog("Copia de seguridad", [[isMobile() ? "Mete una tarjeta SD para poder hacer la copia." : "Conecta un pendrive o disco externo."], [hint, "hint"]], "Entendido", null, false);
  let dest = await choose("¿Dónde guardo la copia?", items, hint);
  if (!dest) return;
  if (dest === "__pick") {
    dest = await invoke("plugin:dialog|open", { options: { directory: true, multiple: false, title: "Elige dónde guardar la copia" } }).catch(() => null);
    if (!dest) return;
  }
  toast("Mirando qué falta por copiar…", 2500);
  const plan = await invoke("backup_plan", { dest }).catch((e) => { toast(String(e)); return null; });
  if (!plan) return;
  const autoBox = el("input", { type: "checkbox", id: "auto-backup" });
  autoBox.checked = isAuto(dest) || !targets.length;
  const autoRow = el("label", { class: "check-row" }, autoBox,
    el("span", {}, isMobile()
      ? "Copiar sola lo nuevo cada vez que abra la app con esta tarjeta puesta"
      : "Copiar sola lo nuevo cada vez que conecte esta unidad"));
  const saveAuto = () => invoke("backup_auto_set", { dest, on: autoBox.checked }).then(loadAutoTargets).catch((e) => toast(String(e), 6000));
  if (!plan.to_copy) {
    const ok = await confirmDialog("La copia está al día", [
      [plan.already ? `Las ${plan.already} fotos ya están copiadas en:` : "No hay fotos que copiar en:"], [plan.dest, "hint"],
      plan.offline ? [`${plan.offline} están en una unidad desconectada; se copiarán cuando la conectes.`] : null,
    ], "Aceptar", autoRow, false);
    if (ok) await saveAuto();
    return;
  }
  const paras = [
    [`Se copiarán ${plan.to_copy} foto${plan.to_copy > 1 ? "s" : ""} y vídeo${plan.to_copy > 1 ? "s" : ""} nuevos (${fmtSize(plan.bytes)}) a:`],
    [plan.dest, "hint"],
    plan.already ? [`${plan.already} ya estaban copiadas y no se repiten.`] : null,
    plan.offline ? [`${plan.offline} están en una unidad desconectada; se copiarán la próxima vez.`] : null,
    plan.dest_free != null ? [`Espacio libre: ${fmtSize(plan.dest_free)}.`, plan.fits ? "hint" : "warn-text"] : null,
    plan.fits ? null : ["No hay espacio suficiente en el destino. Libera espacio o usa otro disco más grande.", "warn-text"],
  ];
  if (!plan.fits) return confirmDialog("No cabe", paras, "Entendido", null, false);
  if (!(await confirmDialog("¿Hacer la copia de seguridad?", paras, "Copiar", autoRow, false))) return;
  await saveAuto();
  await startBackup(dest, false, "Copiando…");
}
async function startBackup(dest, auto, title) {
  await invoke("backup_start", { dest, auto });
  S.backupRunning = true;
  $("scanbar").hidden = false;
  $("scan-title").textContent = title;
  $("scan-detail").textContent = "No desconectes la unidad hasta que termine.";
  $("scan-fill").style.width = "0";
  $("btn-cancel").disabled = false;
  $("btn-add").disabled = true;
}
/// Copia automática: si hay un destino automático conectado con fotos nuevas
/// por copiar, empieza sola. Se mira al abrir la app, al conectar una unidad y
/// después de añadir fotos.
let autoBusy = false;
const autoWarned = new Set();
async function autoBackupCheck() {
  if (autoBusy || S.backupRunning || !$("scanbar").hidden) return;
  autoBusy = true;
  try {
    const due = await invoke("backup_auto_due").catch(() => []);
    for (const d of due) {
      if (!d.plan.to_copy) continue;
      if (!d.plan.fits) {
        if (!autoWarned.has(d.key)) {
          autoWarned.add(d.key);
          toast(`No hay espacio en «${d.label}» para copiar ${d.plan.to_copy} fotos nuevas (${fmtSize(d.plan.bytes)}). Libera espacio en esa unidad.`, 10000);
        }
        continue;
      }
      if (!$("scanbar").hidden) return; // otra tarea acaba de empezar
      S.autoBackupLabel = d.label;
      await startBackup(d.dest, true, `Copia automática a «${d.label}»…`).catch(() => {});
      toast(`Copiando ${d.plan.to_copy} fotos nuevas a «${d.label}». No lo desconectes hasta que termine.`, 6000);
      return;
    }
  } finally { autoBusy = false; }
}
listen("backup-progress", (e) => {
  const p = e.payload;
  if (S.backupRunning) $("scanbar").hidden = false;
  const auto = S.autoBackupLabel ? ` a «${S.autoBackupLabel}»` : "";
  $("scan-title").textContent = p.total ? `Copiando${auto} ${Math.min(p.done + 1, p.total)} de ${p.total}` : "Copiando…";
  $("scan-detail").textContent = p.current || "";
  $("scan-fill").style.width = p.total ? `${(100 * p.done) / p.total}%` : "0";
});
listen("backup-done", async (e) => {
  const { report, error, auto } = e.payload;
  const label = S.autoBackupLabel;
  S.backupRunning = false;
  S.autoBackupLabel = null;
  setScanning(false);
  loadAutoTargets();
  if (error) return toast(`No se pudo terminar la copia: ${error}`, 10000);
  const failed = report.failed.length;
  const extra = failed ? ` ${failed} no se pudieron copiar (${report.failed[0][1]}).` : "";
  if (report.cancelled) return toast(`Copia cancelada: ${report.copied} copiadas. El resto se copiará la próxima vez.`, 8000);
  const where = auto && label ? ` a «${label}»` : "";
  toast(`Copia terminada${where}: ${report.copied} fotos nuevas copiadas.${extra}${isMobile() ? "" : " Ya puedes desconectar la unidad."}`, 10000);
});

// ---------- copia cifrada en Telegram (gratis; se cifra en la app antes de subir) ----------
const ICON_CLOUD = "M19.35 10.04A7.49 7.49 0 0 0 12 4C9.11 4 6.6 5.64 5.35 8.04A5.994 5.994 0 0 0 0 14c0 3.31 2.69 6 6 6h13c2.76 0 5-2.24 5-5 0-2.64-2.05-4.78-4.65-4.96zM10 17l-3.5-3.5 1.41-1.41L10 14.17l4.59-4.59L16 11l-6 6z";
const ICON_TG = "M9.8 15.3 9.6 19c.4 0 .6-.2.8-.4l1.9-1.8 4 2.9c.7.4 1.3.2 1.5-.7l2.7-12.6c.2-1.1-.4-1.6-1.1-1.3L3.6 10.8c-1 .4-1 1-.2 1.3l4.1 1.3 9.5-6c.4-.3.9-.1.6.2z";
function openLink(url) {
  invoke("plugin:opener|open_url", { url }).catch(() => toast(`Abre Telegram y busca ${url.replace("https://t.me/", "@")}`, 8000));
}
function tgLinkButton(label, url) {
  return el("button", { class: "btn tg-link", onclick: (e) => { e.preventDefault(); openLink(url); } }, icon(ICON_TG), label);
}
async function tgStatus() {
  S.tg = await invoke("tg_status").catch(() => null);
  return S.tg;
}
async function telegramFlow() {
  const st = await tgStatus();
  if (!st) return toast("No se pudo leer la configuración de Telegram.");
  if (!st.configured) return telegramSetup();
  const saved = `${st.in_cloud} foto${st.in_cloud === 1 ? "" : "s"} y vídeos (${fmtSize(st.cloud_bytes)})`;
  const items = [
    st.running
      ? { icon: ICON_CLOUD, label: "La copia está en marcha", sub: "Puedes seguir usando la app", value: "nada" }
      : { icon: ICON_CLOUD, label: "Hacer la copia ahora", sub: st.pending ? `${st.pending} nuevas por subir · ${fmtSize(st.pending_bytes)}` : "Todo está guardado", value: "subir" },
    { icon: ICON.restore, label: "Recuperar fotos de la copia", sub: "Descarga las que no estén en este dispositivo", value: "recuperar" },
    { icon: ICON_TG, label: st.auto ? "Copia automática: activada" : "Copia automática: desactivada", sub: st.auto ? "Sube lo nuevo al abrir la app. Toca para desactivar" : "Toca para subir lo nuevo al abrir la app", value: "auto" },
    { icon: ICON_TG, label: `Abrir el chat de la copia`, sub: `@${st.bot_username}`, value: "abrir" },
    { icon: ICON.lock, label: "Desconectar este dispositivo", sub: "La copia de Telegram no se borra", value: "olvidar" },
  ];
  const hint = `Guardado en Telegram: ${saved}. Todo va cifrado con tu contraseña.${st.offline ? ` ${st.offline} están en una unidad desconectada.` : ""}`;
  const c = await choose("Copia en Telegram", items, hint);
  if (c === "subir") return telegramUpload(false);
  if (c === "recuperar") return telegramRestore();
  if (c === "abrir") return openLink(`https://t.me/${st.bot_username}`);
  if (c === "auto") {
    await invoke("tg_set_auto", { auto: !st.auto });
    toast(st.auto ? "Copia automática desactivada." : "Copia automática activada: lo nuevo se subirá al abrir la app.", 6000);
    if (!st.auto) telegramAuto(0);
    return refreshToolsIfOpen();
  }
  if (c === "olvidar") {
    const ok = await confirmDialog("¿Desconectar Telegram de este dispositivo?",
      [["La copia que ya está en Telegram no se borra. Podrás volver a conectarla con el mismo bot y la misma contraseña."]], "Desconectar");
    if (!ok) return;
    await invoke("tg_forget");
    toast("Telegram desconectado de este dispositivo.");
    return refreshToolsIfOpen();
  }
}
function refreshToolsIfOpen() {
  if (S.view.kind === "herramientas") safe(loadPhotos);
}
async function telegramSetup() {
  // Paso 1: el bot.
  let token = "", bot = null;
  while (!bot) {
    const input = el("input", { class: "input", type: "text", value: token, placeholder: "Pega aquí el código, p. ej. 123456789:AAH…", autocomplete: "off", spellcheck: "false" });
    input.addEventListener("keydown", (e) => { if (e.key === "Enter") $("c-ok").click(); });
    const box = el("div", {},
      el("ol", { class: "tg-steps" },
        el("li", {}, "Abre Telegram y busca ", el("strong", {}, "@BotFather"), " (el botón de abajo lo abre)."),
        el("li", {}, "Pulsa «Iniciar» y escribe ", el("strong", {}, "/newbot"), "."),
        el("li", {}, "Elige un nombre (p. ej. «Mis fotos») y después un usuario que termine en «bot» (p. ej. «misfotos_deb_bot»)."),
        el("li", {}, "BotFather te da un código largo. Cópialo y pégalo aquí.")),
      tgLinkButton("Abrir @BotFather", "https://t.me/BotFather"), input);
    setTimeout(() => input.focus(), 0);
    const ok = await confirmDialog("Copia gratis en Telegram · paso 1 de 3",
      [["Tus fotos se guardarán en un chat privado de Telegram, gratis y sin límite de espacio. La app las cifra con tu contraseña antes de subirlas: ni Telegram ni nadie puede verlas."]],
      "Siguiente", box, false);
    if (!ok) return;
    token = input.value.trim();
    if (!token) continue;
    toast("Comprobando el código…");
    bot = await invoke("tg_check_token", { token }).catch((e) => { toast(String(e), 8000); return null; });
  }
  // Paso 2: el chat.
  let chat = null;
  while (!chat) {
    const ok = await confirmDialog("Paso 2 de 3 · Abre tu bot",
      [[`Abre tu bot @${bot.username} en Telegram y pulsa «Iniciar» (o escribe /start). Después vuelve aquí.`]],
      "Ya lo he pulsado", tgLinkButton(`Abrir @${bot.username}`, `https://t.me/${bot.username}`), false);
    if (!ok) return;
    chat = await invoke("tg_find_chat", { token }).catch((e) => { toast(String(e), 8000); return null; });
    if (!chat) toast("Todavía no veo tu mensaje. Abre el bot, pulsa «Iniciar» y vuelve a probar.", 8000);
  }
  // Paso 3: la contraseña.
  for (;;) {
    const pw1 = el("input", { class: "input", type: "password", autocomplete: "new-password", placeholder: chat.has_backup ? "Tu contraseña de la copia" : "Contraseña (mínimo 8 caracteres)" });
    const pw2 = el("input", { class: "input", type: "password", autocomplete: "new-password", placeholder: "Repite la contraseña" });
    const understand = el("input", { type: "checkbox" });
    const auto = el("input", { type: "checkbox" });
    auto.checked = !isMobile();
    setTimeout(() => pw1.focus(), 0);
    const box = el("div", {}, pw1, chat.has_backup ? null : pw2,
      chat.has_backup ? null : el("label", { class: "tg-check" }, understand,
        el("span", {}, el("strong", {}, "Entiendo que si olvido la contraseña, la copia no se puede recuperar."), " Nadie puede recuperarla, tampoco App Fotos. Apúntala en un papel y guárdala.")),
      el("label", { class: "tg-check" }, auto, el("span", {}, "Subir las fotos nuevas automáticamente al abrir la app", isMobile() ? " (usa internet: mejor con WiFi)" : "")));
    const ok = await confirmDialog("Paso 3 de 3 · Tu contraseña",
      chat.has_backup
        ? [[`Conectado con ${chat.name || "tu chat"}. Ya hay una copia de App Fotos en este chat: escribe la misma contraseña que usaste la primera vez.`]]
        : [[`Conectado con ${chat.name || "tu chat"}. Crea la contraseña que cifrará tus fotos.`], ["Si pierdes la contraseña, pierdes la copia.", "warn-text"]],
      "Guardar", box, false);
    if (!ok) return;
    if (!chat.has_backup) {
      if (pw1.value.length < 8) { toast("La contraseña debe tener al menos 8 caracteres."); continue; }
      if (pw1.value !== pw2.value) { toast("Las contraseñas no coinciden."); continue; }
      if (!understand.checked) { toast("Marca la casilla para confirmar que lo entiendes."); continue; }
    }
    toast("Preparando la copia…", 10000);
    const done = await invoke("tg_setup", { token, chatId: chat.chat_id, chatName: chat.name || "", password: pw1.value, auto: auto.checked })
      .then(() => true).catch((e) => { toast(String(e), 9000); return false; });
    if (done) break;
  }
  const st = await tgStatus();
  refreshToolsIfOpen();
  if (!st || !st.pending) return toast(st && st.in_cloud ? `Conectado. La copia ya tiene ${st.in_cloud} fotos y vídeos.` : "Conectado. Cuando añadas fotos, se subirán.", 7000);
  const go = await confirmDialog("¡Listo!",
    [[`Hay ${st.pending} fotos y vídeos por subir (${fmtSize(st.pending_bytes)}).`],
     ["La primera copia puede tardar horas si tienes muchas fotos. Puedes seguir usando la app; si la cierras, continúa la próxima vez donde se quedó.", "hint"]],
    "Empezar la copia", null, false);
  if (go) telegramUpload(false);
}
async function telegramUpload(quiet) {
  const r = await invoke("tg_upload_start", { quiet }).then(() => true).catch((e) => { if (!quiet) toast(String(e), 7000); return false; });
  if (r) {
    S.tgQuiet = quiet;
    if (!quiet) tgBar("Preparando la copia en Telegram…", "", 0);
  }
}
async function telegramRestore() {
  toast("Consultando la copia en Telegram…", 10000);
  const plan = await invoke("tg_restore_plan").catch((e) => { toast(String(e), 8000); return null; });
  if (!plan) return;
  $("toast").hidden = true;
  let all = false;
  if (!plan.missing) {
    const again = await confirmDialog("Todo está en este dispositivo",
      [[`Las ${plan.in_cloud} fotos y vídeos de la copia ya están en este dispositivo.`], ["Si quieres, puedes descargar igualmente una copia de todas.", "hint"]],
      "Descargar todas", null, false);
    if (!again) return;
    all = true;
  }
  const n = all ? plan.in_cloud : plan.missing;
  const bytes = all ? plan.cloud_bytes : plan.missing_bytes;
  let dest = null;
  if (!isMobile()) {
    dest = await invoke("plugin:dialog|open", { options: { directory: true, multiple: false, title: "¿Dónde guardo las fotos recuperadas?" } }).catch(() => null);
    if (!dest) return;
  }
  const ok = await confirmDialog("¿Recuperar fotos?",
    [[`Se descargarán y descifrarán ${n} fotos y vídeos (${fmtSize(bytes)}).`],
     [`Se guardan en la carpeta «Restauradas de Telegram»${isMobile() ? " dentro de Imágenes" : ""}, ordenadas por año y mes, y después aparecen en la app. No se borra ni se sobrescribe nada.`, "hint"]],
    "Recuperar", null, false);
  if (!ok) return;
  const started = await invoke("tg_restore_start", { dest, all }).then(() => true).catch((e) => { toast(String(e), 7000); return false; });
  if (started) { S.tgQuiet = false; tgBar("Recuperando de Telegram…", "", 0); }
}
function tgBar(title, detail, pct) {
  $("tgbar").hidden = false;
  $("tg-title").textContent = title;
  $("tg-detail").textContent = detail;
  $("tg-fill").style.width = `${pct}%`;
  $("tg-cancel").disabled = false;
}
listen("tg-progress", (e) => {
  const [p, kind] = e.payload;
  const verb = kind === "restore" ? "Recuperando" : "Guardando en Telegram";
  // La subida cuenta también lo ya guardado otras veces: no vuelve a cero.
  const pct = kind === "upload"
    ? (p.total ? (100 * p.done) / p.total : 0)
    : p.bytes_total ? (100 * p.bytes_done) / p.bytes_total : p.total ? (100 * p.done) / p.total : 0;
  const n = (x) => x.toLocaleString(LOCALE);
  tgBar(!p.total ? `${verb}…`
    : kind === "upload" ? `Guardadas en Telegram: ${n(p.done)} de ${n(p.total)}`
    : `${verb} ${n(Math.min(p.done + 1, p.total))} de ${n(p.total)}`,
    p.current ? `${p.current} · cifrado` : "", pct);
});
listen("tg-done", async (e) => {
  const d = e.payload;
  $("tgbar").hidden = true;
  await tgStatus();
  refreshToolsIfOpen();
  if (d.error) {
    if (!d.quiet) toast(`No se pudo terminar: ${d.error}`, 9000);
    return;
  }
  if (d.kind === "upload") {
    const r = d.upload;
    if (d.quiet && !r.uploaded && !r.failed.length) return;
    const extra = r.failed.length ? ` ${r.failed.length} no se pudieron subir (se intentará otra vez).` : "";
    toast(`${r.cancelled ? "Copia parada" : "Copia en Telegram al día"}: ${r.uploaded} subidas. En total, ${r.in_cloud} guardadas.${extra}`, 8000);
  } else {
    const r = d.restore;
    const extra = r.failed.length ? ` ${r.failed.length} no se pudieron recuperar.` : "";
    toast(`${r.cancelled ? "Recuperación parada" : "Recuperación terminada"}: ${r.restored} fotos.${extra}`, 8000);
    // Que aparezcan en la app (si no hay otra tarea en marcha).
    if (r.restored) setTimeout(() => invoke("add_folder", { path: r.folder }).then(() => setScanning(true)).catch(() => {}), 500);
  }
});
$("tg-cancel").addEventListener("click", () => {
  invoke("tg_cancel");
  $("tg-cancel").disabled = true;
  $("tg-title").textContent = "Parando…";
});
/// Copia automática: sube lo nuevo en segundo plano, sin preguntar.
async function telegramAuto(delay = 15000) {
  setTimeout(async () => {
    const st = await tgStatus();
    if (st && st.configured && st.auto && !st.running && st.pending) telegramUpload(true);
  }, delay);
}

// ---------- copia cifrada en MEGA (20 GB gratis; se cifra en la app antes de subir) ----------
const ICON_MEGA = "M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20zm5.2 13.6h-1.9v-5.2l-2.6 2.9h-1.4l-2.6-2.9v5.2H6.8V8.4h1.7l3.5 3.8 3.5-3.8h1.7v7.2z";
function megaLinkButton(label, url) {
  return el("button", { class: "btn tg-link", onclick: (e) => { e.preventDefault(); invoke("plugin:opener|open_url", { url }).catch(() => toast(`Abre ${url} en el navegador`, 8000)); } }, icon(ICON_MEGA), label);
}
async function megaStatus() {
  S.mega = await invoke("mega_status").catch(() => null);
  return S.mega;
}
function megaFree(st) {
  return st && st.total ? Math.max(0, st.total - st.used) : 0;
}
function megaSpaceText(st) {
  if (!st || !st.total) return "";
  return `Espacio en MEGA: ${fmtSize(st.used)} usados de ${fmtSize(st.total)} · quedan ${fmtSize(megaFree(st))}.`;
}
/// Desplegable con los pasos para crear la cuenta y lo que conviene saber.
function megaGuide() {
  return el("div", { class: "mega-guide" },
    el("details", {},
      el("summary", {}, "¿No tienes cuenta de MEGA? Toca aquí para ver cómo crearla (gratis)"),
      el("ol", { class: "tg-steps" },
        el("li", {}, "Pulsa el botón ", el("strong", {}, "«Abrir mega.nz»"), " de abajo (se abre en el navegador)."),
        el("li", {}, "Pulsa ", el("strong", {}, "«Crear cuenta»"), " (en inglés, «Sign up»). Es gratis y no pide tarjeta."),
        el("li", {}, "Escribe tu nombre, tu correo y una contraseña para MEGA. Acepta las condiciones y pulsa crear."),
        el("li", {}, "Abre el correo que te envía MEGA y pulsa el enlace para ", el("strong", {}, "confirmar la cuenta"), "."),
        el("li", {}, "Si te pregunta qué plan quieres, elige ", el("strong", {}, "«Gratis»"), " («Free»)."),
        el("li", {}, "Vuelve aquí y escribe el correo y la contraseña de MEGA.")),
      megaLinkButton("Abrir mega.nz", "https://mega.nz/register")),
    el("details", {},
      el("summary", {}, "Bueno saber (toca para leer)"),
      el("ul", { class: "tg-steps" },
        el("li", {}, "La cuenta gratis trae unos 20 GB. La app te muestra el espacio real y te avisa antes de llenarla; nunca borra nada para hacer sitio."),
        el("li", {}, "Las fotos se cifran en tu dispositivo con la contraseña de la copia. En MEGA solo se ven archivos con nombres sin sentido."),
        el("li", {}, "La app no guarda tu contraseña de MEGA: guarda una sesión, como cuando dejas abierta la web."),
        el("li", {}, "MEGA puede cerrar cuentas gratis que no se usan en más de 3 meses. Si la copia automática está activada la app entra sola; aun así, entra en mega.nz de vez en cuando."),
        el("li", {}, "Recuperar muchas fotos de golpe puede pararse por el límite diario de descargas gratis de MEGA. Espera unas horas y pulsa otra vez «Recuperar»: sigue donde se quedó."),
        el("li", {}, "Puedes tener a la vez la copia en Telegram y la de MEGA: son independientes."))));
}
async function megaFlow() {
  const st = await megaStatus();
  if (!st) return toast("No se pudo leer la configuración de MEGA.");
  if (!st.configured) return megaSetup();
  const saved = `${st.in_cloud} foto${st.in_cloud === 1 ? "" : "s"} y vídeos (${fmtSize(st.cloud_bytes)})`;
  const items = [
    st.running
      ? { icon: ICON_CLOUD, label: "La copia está en marcha", sub: "Puedes seguir usando la app", value: "nada" }
      : { icon: ICON_CLOUD, label: "Hacer la copia ahora", sub: st.pending ? `${st.pending} nuevas por subir · ${fmtSize(st.pending_bytes)}` : "Todo está guardado", value: "subir" },
    { icon: ICON.restore, label: "Recuperar fotos de la copia", sub: "Descarga las que no estén en este dispositivo", value: "recuperar" },
    { icon: ICON_MEGA, label: st.auto ? "Copia automática: activada" : "Copia automática: desactivada", sub: st.auto ? "Sube lo nuevo al abrir la app. Toca para desactivar" : "Toca para subir lo nuevo al abrir la app", value: "auto" },
    { icon: ICON_MEGA, label: "Abrir MEGA en el navegador", sub: st.email, value: "abrir" },
    { icon: ICON.lock, label: "Desconectar este dispositivo", sub: "La copia de MEGA no se borra", value: "olvidar" },
  ];
  const full = st.total && st.pending_bytes > megaFree(st) ? " No cabe todo lo pendiente: se subirá hasta llenar la cuenta." : "";
  const hint = `Guardado en MEGA: ${saved}. Todo va cifrado con tu contraseña. ${megaSpaceText(st)}${full}${st.offline ? ` ${st.offline} están en una unidad desconectada.` : ""}`;
  const c = await choose("Copia en MEGA", items, hint);
  if (c === "subir") return megaUpload(false);
  if (c === "recuperar") return megaRestore();
  if (c === "abrir") return invoke("plugin:opener|open_url", { url: "https://mega.nz/fm" }).catch(() => toast("Abre mega.nz en el navegador", 6000));
  if (c === "auto") {
    await invoke("mega_set_auto", { auto: !st.auto });
    toast(st.auto ? "Copia automática desactivada." : "Copia automática activada: lo nuevo se subirá al abrir la app.", 6000);
    if (!st.auto) megaAuto(0);
    return refreshToolsIfOpen();
  }
  if (c === "olvidar") {
    const ok = await confirmDialog("¿Desconectar MEGA de este dispositivo?",
      [["La copia que ya está en MEGA no se borra. Podrás volver a conectarla con la misma cuenta y la misma contraseña de la copia."]], "Desconectar");
    if (!ok) return;
    const done = await invoke("mega_forget").then(() => true).catch((e) => { toast(String(e), 7000); return false; });
    if (done) toast("MEGA desconectado de este dispositivo.");
    return refreshToolsIfOpen();
  }
}
async function megaSetup() {
  // Paso 1: la cuenta de MEGA.
  let email = "", info = null, askCode = false;
  while (!info) {
    const mail = el("input", { class: "input", type: "email", value: email, placeholder: "Correo de tu cuenta de MEGA", autocomplete: "username", spellcheck: "false" });
    const pass = el("input", { class: "input", type: "password", placeholder: "Contraseña de MEGA", autocomplete: "current-password" });
    const code = el("input", { class: "input", type: "text", inputmode: "numeric", placeholder: "Código de 6 cifras de tu app de verificación", autocomplete: "one-time-code" });
    for (const i of [mail, pass, code]) i.addEventListener("keydown", (e) => { if (e.key === "Enter") $("c-ok").click(); });
    setTimeout(() => (email ? pass : mail).focus(), 0);
    const box = el("div", { class: "mega-form" }, megaGuide(), mail, pass, askCode ? code : null);
    const ok = await confirmDialog("Copia en MEGA (20 GB gratis) · paso 1 de 2",
      [["Guarda tus fotos y vídeos en tu cuenta de MEGA. La app los cifra con tu contraseña antes de subirlos: ni MEGA ni nadie puede verlos."]],
      "Entrar", box, false);
    if (!ok) return;
    email = mail.value.trim();
    if (!email || !pass.value) { toast("Escribe el correo y la contraseña de MEGA."); continue; }
    toast("Entrando en MEGA…", 20000);
    info = await invoke("mega_login", { email, password: pass.value, mfa: askCode ? code.value.trim() : null })
      .catch((e) => { const m = String(e); if (m.includes("dos pasos") || m.includes("verificación")) askCode = true; toast(m, 9000); return null; });
  }
  $("toast").hidden = true;
  // Paso 2: la contraseña de la copia.
  const space = info.total ? `Tu cuenta tiene ${fmtSize(Math.max(0, info.total - info.used))} libres de ${fmtSize(info.total)}.` : "";
  for (;;) {
    const pw1 = el("input", { class: "input", type: "password", autocomplete: "new-password", placeholder: info.has_backup ? "Tu contraseña de la copia" : "Contraseña de la copia (mínimo 8 caracteres)" });
    const pw2 = el("input", { class: "input", type: "password", autocomplete: "new-password", placeholder: "Repite la contraseña" });
    const understand = el("input", { type: "checkbox" });
    const auto = el("input", { type: "checkbox" });
    auto.checked = !isMobile();
    setTimeout(() => pw1.focus(), 0);
    const box = el("div", {}, pw1, info.has_backup ? null : pw2,
      info.has_backup ? null : el("label", { class: "tg-check" }, understand,
        el("span", {}, el("strong", {}, "Entiendo que si olvido la contraseña de la copia, las fotos no se pueden recuperar."), " Nadie puede recuperarla, tampoco MEGA ni App Fotos. Apúntala en un papel y guárdala.")),
      el("label", { class: "tg-check" }, auto, el("span", {}, "Subir las fotos nuevas automáticamente al abrir la app", isMobile() ? " (usa internet: mejor con WiFi)" : "")));
    const ok = await confirmDialog("Paso 2 de 2 · La contraseña de la copia",
      info.has_backup
        ? [[`Conectado con ${info.email}. ${space}`], ["Ya hay una copia de App Fotos en esta cuenta: escribe la misma contraseña de la copia que usaste la primera vez."]]
        : [[`Conectado con ${info.email}. ${space}`], ["Crea la contraseña que cifrará tus fotos. Puede ser distinta de la de MEGA (mejor así)."], ["Si pierdes esta contraseña, pierdes la copia.", "warn-text"]],
      "Guardar", box, false);
    if (!ok) return;
    if (!info.has_backup) {
      if (pw1.value.length < 8) { toast("La contraseña debe tener al menos 8 caracteres."); continue; }
      if (pw1.value !== pw2.value) { toast("Las contraseñas no coinciden."); continue; }
      if (!understand.checked) { toast("Marca la casilla para confirmar que lo entiendes."); continue; }
    }
    toast("Preparando la copia…", 15000);
    const done = await invoke("mega_setup", { password: pw1.value, auto: auto.checked })
      .then(() => true).catch((e) => { toast(String(e), 9000); return false; });
    if (done) break;
  }
  $("toast").hidden = true;
  const st = await megaStatus();
  refreshToolsIfOpen();
  if (!st || !st.pending) return toast(st && st.in_cloud ? `Conectado. La copia ya tiene ${st.in_cloud} fotos y vídeos.` : "Conectado. Cuando añadas fotos, se subirán.", 7000);
  const free = megaFree(st);
  const go = await confirmDialog("¡Listo!",
    [[`Hay ${st.pending} fotos y vídeos por subir (${fmtSize(st.pending_bytes)}).`],
     st.total && st.pending_bytes > free ? [`En tu cuenta de MEGA quedan ${fmtSize(free)}: no cabe todo. Se subirán hasta llenarla y te avisaré. No se borra nada.`, "warn-text"] : null,
     ["La primera copia puede tardar horas si tienes muchas fotos. Puedes seguir usando la app; si la cierras, continúa la próxima vez donde se quedó, sin repetir lo ya subido.", "hint"]],
    "Empezar la copia", null, false);
  if (go) megaUpload(false);
}
async function megaUpload(quiet) {
  const r = await invoke("mega_upload_start", { quiet }).then(() => true).catch((e) => { if (!quiet) toast(String(e), 7000); return false; });
  if (r && !quiet) megaBar("Preparando la copia en MEGA…", "", 0);
  if (r) S.megaQuiet = quiet;
}
async function megaRestore() {
  toast("Consultando la copia en MEGA…", 15000);
  const plan = await invoke("mega_restore_plan").catch((e) => { toast(String(e), 8000); return null; });
  if (!plan) return;
  $("toast").hidden = true;
  let all = false;
  if (!plan.missing) {
    const again = await confirmDialog("Todo está en este dispositivo",
      [[`Las ${plan.in_cloud} fotos y vídeos de la copia ya están en este dispositivo.`], ["Si quieres, puedes descargar igualmente una copia de todas.", "hint"]],
      "Descargar todas", null, false);
    if (!again) return;
    all = true;
  }
  const n = all ? plan.in_cloud : plan.missing;
  const bytes = all ? plan.cloud_bytes : plan.missing_bytes;
  let dest = null;
  if (!isMobile()) {
    dest = await invoke("plugin:dialog|open", { options: { directory: true, multiple: false, title: "¿Dónde guardo las fotos recuperadas?" } }).catch(() => null);
    if (!dest) return;
  }
  const ok = await confirmDialog("¿Recuperar fotos?",
    [[`Se descargarán y descifrarán ${n} fotos y vídeos (${fmtSize(bytes)}).`],
     [`Se guardan en la carpeta «Restauradas de MEGA»${isMobile() ? " dentro de Imágenes" : ""}, ordenadas por año y mes, y después aparecen en la app. No se borra ni se sobrescribe nada.`, "hint"],
     ["MEGA limita las descargas gratis por día: si se para, vuelve a pulsar «Recuperar» más tarde y seguirá donde se quedó.", "hint"]],
    "Recuperar", null, false);
  if (!ok) return;
  const started = await invoke("mega_restore_start", { dest, all }).then(() => true).catch((e) => { toast(String(e), 7000); return false; });
  if (started) { S.megaQuiet = false; megaBar("Recuperando de MEGA…", "", 0); }
}
function megaBar(title, detail, pct) {
  $("megabar").hidden = false;
  $("mega-title").textContent = title;
  $("mega-detail").textContent = detail;
  $("mega-fill").style.width = `${pct}%`;
  $("mega-cancel").disabled = false;
}
listen("mega-progress", (e) => {
  const [p, kind, quiet] = e.payload;
  if (quiet && $("megabar").hidden && !p.bytes_done) return; // la automática no molesta al empezar
  const verb = kind === "restore" ? "Recuperando de MEGA" : "Guardando en MEGA";
  const pct = p.bytes_total ? (100 * p.bytes_done) / p.bytes_total : p.total ? (100 * p.done) / p.total : 0;
  megaBar(p.total ? `${verb} ${Math.min(p.done + 1, p.total)} de ${p.total}` : `${verb}…`,
    p.current ? `${p.current} · cifrado` : "", pct);
});
listen("mega-done", async (e) => {
  const d = e.payload;
  $("megabar").hidden = true;
  const st = await megaStatus();
  refreshToolsIfOpen();
  if (d.error) {
    if (!d.quiet) toast(`No se pudo terminar: ${d.error}`, 9000);
    return;
  }
  if (d.kind === "upload") {
    const r = d.upload;
    if (r.full) {
      // Aviso aunque sea la automática: es importante.
      return toast(`Tu cuenta de MEGA está llena: ${r.uploaded} subidas, ${r.left} se quedaron sin subir. Libera espacio en MEGA o usa otra copia (Telegram o un disco). No se ha borrado nada.`, 15000);
    }
    if (d.quiet && !r.uploaded && !r.failed.length) return;
    const extra = r.failed.length ? ` ${r.failed.length} no se pudieron subir (${r.failed[0][1]}). Se intentará otra vez.` : "";
    const space = r.total ? ` Quedan ${fmtSize(Math.max(0, r.total - r.used))} libres.` : "";
    const low = r.total && r.total - r.used < 1024 ** 3 ? " ¡Queda poco espacio en MEGA!" : "";
    toast(`${r.cancelled ? "Copia parada" : "Copia en MEGA al día"}: ${r.uploaded} subidas. En total, ${r.in_cloud} guardadas.${space}${low}${extra}`, 9000);
  } else {
    const r = d.restore;
    const extra = r.failed.length ? ` ${r.failed.length} no se pudieron recuperar (${r.failed[0][1]}).` : "";
    toast(`${r.cancelled ? "Recuperación parada" : "Recuperación terminada"}: ${r.restored} fotos.${extra}`, 10000);
    if (r.restored) setTimeout(() => invoke("add_folder", { path: r.folder }).then(() => setScanning(true)).catch(() => {}), 500);
  }
  void st;
});
$("mega-cancel").addEventListener("click", () => {
  invoke("mega_cancel");
  $("mega-cancel").disabled = true;
  $("mega-title").textContent = "Parando… (lo ya subido queda guardado)";
});
/// Copia automática: sube lo nuevo en segundo plano, sin preguntar.
async function megaAuto(delay = 20000) {
  setTimeout(async () => {
    const st = await megaStatus();
    if (st && st.configured && st.auto && !st.running && st.pending) megaUpload(true);
  }, delay);
}

// ---------- pasar fotos del teléfono al ordenador (red de casa) ----------
async function receiveFlow() {
  const dest = await invoke("plugin:dialog|open", {
    options: { directory: true, multiple: false, title: "¿En qué carpeta guardo las fotos del teléfono?" },
  }).catch(() => null);
  if (!dest) return;
  const info = await invoke("receive_start", { dest }).catch((e) => { toast(String(e), 8000); return null; });
  if (!info) return;
  let n = 0, dup = 0;
  const count = el("div", { class: "recv-count" }, "Esperando al teléfono…");
  const un = await listen("receive-file", (e) => {
    if (e.payload.duplicate) dup++; else n++;
    count.textContent = `Recibidas: ${n}${dup ? ` · ya estaban: ${dup}` : ""} · última: ${e.payload.name}`;
  });
  const box = el("div", {},
    el("p", {}, "En el teléfono abre App Fotos → «Enviar al ordenador», elige ", el("strong", {}, info.name), " y escribe este código:"),
    el("div", { class: "code-box" }, info.code),
    count,
    el("p", { class: "hint" }, `Los dos tienen que estar en la misma red (WiFi de casa, hotspot del teléfono o anclaje USB). Si el teléfono no encuentra el ordenador, escribe esta dirección: ${info.ips.join(" o ") || "(sin red)"}. Si Windows pregunta por el Firewall, pulsa «Permitir».`),
    el("p", { class: "hint" }, `Se guardan en: ${dest}, ordenadas por año y mes. Nada se borra del teléfono.`));
  const p = confirmDialog("Recibir fotos del teléfono", [], "Terminar", box, false);
  $("c-cancel").hidden = true;
  await p;
  $("c-cancel").hidden = false;
  un();
  await invoke("receive_stop");
  if (n) {
    toast(`${n} fotos recibidas. Añadiéndolas al catálogo…`, 5000);
    await safe(async () => { await invoke("add_folder", { path: dest }); setScanning(true); });
  }
}

async function sendFlow(photoIds = []) {
  toast("Buscando ordenadores en la red…", 3500);
  const found = await invoke("find_computers").catch(() => []);
  const items = found.map((c) => ({ icon: "M20 18c1.1 0 2-.9 2-2V6a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2v10c0 1.1.9 2 2 2H0v2h24v-2h-4zM4 6h16v10H4V6z", label: c.name, sub: c.addr, value: c.addr }));
  items.push({ icon: ICON.folder, label: "Escribir la dirección", sub: "Si no aparece tu ordenador", value: "__manual" });
  let addr = await choose(found.length ? "¿A qué ordenador?" : "No se ha encontrado ningún ordenador", items,
    "En el ordenador abre App Fotos → «Recibir del teléfono». Los dos tienen que estar en la misma red (WiFi, hotspot o anclaje USB).");
  if (!addr) return;
  if (addr === "__manual") {
    addr = await promptDialog("Dirección del ordenador", "", "Es la que aparece en el ordenador, por ejemplo 192.168.1.20");
    if (!addr) return;
    addr = addr.trim();
  }
  const code = await askPin("Código del ordenador", "Escribe las 6 cifras que aparecen en la pantalla del ordenador.");
  if (!code) return;
  const name = await invoke("computer_hello", { addr, code }).catch((e) => { toast(String(e), 7000); return null; });
  if (!name) return;
  const plan = await invoke("send_plan", { photoIds });
  if (!plan.to_send) return toast(plan.already ? "Todas esas fotos ya están en el ordenador." : "No hay fotos que enviar.", 6000);
  const ok = await confirmDialog(`¿Enviar a ${name}?`, [
    [`Se enviarán ${plan.to_send} foto${plan.to_send > 1 ? "s" : ""} y vídeo${plan.to_send > 1 ? "s" : ""} (${fmtSize(plan.bytes)})${photoIds.length ? "" : " que aún no están en el ordenador"}.`],
    plan.already ? [`${plan.already} ya se enviaron antes y no se repiten.`] : null,
    ["Es una copia: nada se borra del teléfono. Después podrás liberar espacio desde «Revisar → Espacio»."],
  ], "Enviar", null, false);
  if (!ok) return;
  await safe(async () => {
    await invoke("send_start", { addr, code, photoIds });
    $("scanbar").hidden = false;
    $("scan-title").textContent = "Enviando…";
    $("scan-detail").textContent = "Mantén la app abierta y el teléfono cerca del WiFi.";
    $("scan-fill").style.width = "0";
    $("btn-cancel").disabled = false;
    $("btn-add").disabled = true;
    clearSelection();
  });
}
listen("send-progress", (e) => {
  const p = e.payload;
  $("scan-title").textContent = p.total ? `Enviando ${Math.min(p.done + 1, p.total)} de ${p.total}` : "Enviando…";
  $("scan-detail").textContent = p.current || "";
  $("scan-fill").style.width = p.total ? `${(100 * p.done) / p.total}%` : "0";
});
listen("send-done", (e) => {
  const d = e.payload;
  setScanning(false);
  if (d.error) return toast(`Se enviaron ${d.sent}. Se paró: ${d.error}`, 9000);
  toast(`${d.cancelled ? "Envío cancelado" : "Envío terminado"}: ${d.sent} enviadas${d.already ? `, ${d.already} ya estaban` : ""}. Ya están a salvo en el ordenador.`, 8000);
});

// ---------- álbumes propios (solo referencias: las fotos no se copian) ----------
// ---------- personas (caras) ----------
const ICON_PERSON = "M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zm0 2c-2.7 0-8 1.3-8 4v2h16v-2c0-2.7-5.3-4-8-4z";
const ICON_PAW = "M4.5 9.5a2 2.5 0 1 0 4 0 2 2.5 0 1 0-4 0zm4-4a2 2.5 0 1 0 4 0 2 2.5 0 1 0-4 0zm3 0a2 2.5 0 1 0 4 0 2 2.5 0 1 0-4 0zm4 4a2 2.5 0 1 0 4 0 2 2.5 0 1 0-4 0zM12 11c-2.5 0-6 3.5-6 6.5 0 1.5 1 2.5 2.5 2.5 1.3 0 2.2-.7 3.5-.7s2.2.7 3.5.7c1.5 0 2.5-1 2.5-2.5 0-3-3.5-6.5-6-6.5z";
// Nombre para mostrar: el que tenga o, si no tiene, qué es.
function personName(p) {
  return p.name || (p.kind === 1 ? "Gato sin nombre" : p.kind === 2 ? "Perro sin nombre" : "Sin nombre");
}
function personIcon(p) { return p.kind ? ICON_PAW : ICON_PERSON; }
// Opciones para crear a quién pasar fotos: persona, gato o perro.
const NEW_WHO = [
  { icon: "M19 13h-6v6h-2v-6H5v-2h6V5h2v6h6z", label: "Persona nueva…", value: "__new" },
  { icon: ICON_PAW, label: "Gato nuevo…", value: "__new1" },
  { icon: ICON_PAW, label: "Perro nuevo…", value: "__new2" },
];
function renderPersons(v) {
  const F = S.faces || {};
  v.append(el("div", { class: "section-head" }, el("h1", {}, "Personas"),
    F.enabled ? el("button", { class: "btn small ghost", onclick: () => safe(disableFaces) }, "Desactivar") : null));
  if (!F.enabled) {
    return v.append(el("div", { class: "empty" }, bigIcon(ICON_PERSON),
      el("h2", {}, "Agrupar fotos por caras"),
      el("p", {}, `La app busca las caras de tus fotos y junta las de la misma persona, para que puedas ponerles nombre y ver todas sus fotos. Se hace en tu ${isMobile() ? "teléfono" : "ordenador"}, sin internet: nada sale de aquí.`),
      el("p", {}, "También encuentra a tus gatos y perros, y junta las fotos de cada uno."),
      el("p", {}, "Las fotos no se mueven ni se copian. Puedes desactivarlo cuando quieras."),
      el("button", { class: "btn primary", onclick: () => safe(enableFaces) }, "Activar")));
  }
  const busy = F.running;
  const left = F.total - F.done;
  if (F.running && F.total) {
    v.append(el("p", { class: "hint" }, `Buscando caras, gatos y perros… Llevo ${F.done.toLocaleString(LOCALE)} de ${F.total.toLocaleString(LOCALE)} fotos. Puedes seguir usando la app; irán apareciendo.`));
  } else if (F.error) {
    v.append(el("div", { class: "hint warn" },
      el("p", {}, el("b", {}, "La búsqueda de caras se ha parado por un problema.")),
      el("p", {}, `Motivo: ${F.error}`),
      el("p", {}, `Faltan ${left.toLocaleString(LOCALE)} fotos por mirar. Tus fotos no se han tocado.`),
      el("button", { class: "btn primary small", onclick: () => safe(restartFaces) }, "Volver a intentarlo")));
  } else if (left > 0) {
    v.append(el("div", { class: "hint" },
      el("p", {}, `La búsqueda de caras está en pausa. Faltan ${left.toLocaleString(LOCALE)} fotos por mirar.`),
      el("button", { class: "btn primary small", onclick: () => safe(restartFaces) }, "Seguir buscando")));
  }
  const P = S.persons || [];
  const shown = P.filter((p) => !p.hidden && !p.kind);
  const pets = P.filter((p) => !p.hidden && p.kind);
  const hidden = P.filter((p) => p.hidden);
  if (!shown.length && !pets.length && !hidden.length) {
    return v.append(el("p", { class: "muted", style: "margin-top:24px" }, busy
      ? "Aún no he encontrado a nadie que salga en varias fotos."
      : "No he encontrado a nadie que salga en más de una foto."));
  }
  const personCard = (p) => el("button", { class: "card person-card", onclick: () => go({ kind: "persona", id: p.id }) },
    el("div", { class: "cover round" }, faceImg(p)),
    el("div", { class: "card-title" }, p.name || (p.kind === 1 ? "Gato" : p.kind === 2 ? "Perro" : "Sin nombre")),
    el("div", { class: "card-sub" }, `${p.kind && p.name ? (p.kind === 1 ? "Gato · " : "Perro · ") : ""}${p.photo_ids.length} foto${p.photo_ids.length === 1 ? "" : "s"}`));
  if (shown.length) {
    v.append(el("p", { class: "muted" }, "Toca una cara para ver sus fotos y ponerle nombre. Si una persona sale repetida, ábrela y pulsa «Es la misma persona que…»."),
      el("div", { class: "cards persons" }, shown.map(personCard)));
  }
  if (pets.length) {
    v.append(el("h2", { class: "persons-sub" }, "Gatos y perros"),
      el("p", { class: "muted" }, "Toca uno para ver sus fotos y ponerle nombre. Si sale repetido, ábrelo y pulsa «Es el mismo animal que…»."),
      el("div", { class: "cards persons" }, pets.map(personCard)));
  }
  if (hidden.length) {
    // Plegadas: solo se ven si el usuario pulsa «Ocultas».
    const open = !!S.showHiddenPersons;
    const list = el("div", { class: "cards persons", hidden: !open }, open ? hidden.map(personCard) : []);
    const head = el("button", { class: "hidden-toggle", "aria-expanded": String(open), onclick: () => {
      S.showHiddenPersons = !S.showHiddenPersons;
      const now = S.showHiddenPersons;
      if (now && !list.children.length) list.append(...hidden.map(personCard));
      list.hidden = !now;
      head.setAttribute("aria-expanded", String(now));
      arrow.textContent = now ? "▾" : "▸";
    } }, el("span", { class: "arrow" }, open ? "▾" : "▸"), ` Ocultas (${hidden.length})`);
    const arrow = head.querySelector(".arrow");
    v.append(head, list);
  }
}
async function newPerson(kind = 0) {
  const name = kind
    ? await promptDialog(kind === 1 ? "Gato nuevo" : "Perro nuevo", "", "Escribe su nombre, por ejemplo «Luna» o «Toby».")
    : await promptDialog("Persona nueva", "", "Escribe su nombre, por ejemplo «Mamá» o «Lucía».");
  if (!name || !name.trim()) return null;
  return invoke("person_create", { name, kind });
}
// Valor elegido en una lista con NEW_WHO → id de la persona (creándola si es nueva).
async function pickedPerson(pick) {
  if (typeof pick === "string" && pick.startsWith("__new")) return newPerson(Number(pick.slice(5)) || 0);
  return pick;
}
async function photosToPerson(ids) {
  const P = await invoke("persons").catch(() => []);
  const pick = await choose("¿Quién sale en estas fotos?", [
    ...NEW_WHO,
    ...P.map((x) => ({ icon: personIcon(x), img: x.cover, imgAlt: x.cover_thumb, label: personName(x), sub: `${x.photo_ids.length} fotos`, value: x.id })),
  ]);
  if (pick == null) return;
  const to = await pickedPerson(pick);
  if (to == null) return;
  await invoke("person_add_photos", { to, from: null, photoIds: ids });
  clearSelection();
  toast("Listo. Ya salen en Personas. Las fotos no se han tocado.");
}
// Cara recortada; si no hay recorte (foto añadida a mano), la miniatura de la foto.
function faceImg(p, cls) {
  const img = el("img", { src: fileSrc(p.cover), loading: "lazy", alt: "", class: cls || false });
  img.onerror = () => { if (p.cover_thumb && !img.dataset.alt) { img.dataset.alt = "1"; img.src = fileSrc(p.cover_thumb); } };
  return img;
}
async function restartFaces() {
  await invoke("faces_start");
  S.faces = await invoke("faces_status").catch(() => S.faces);
  toast("Sigo buscando caras, poco a poco.");
  await loadPhotos();
}
async function enableFaces() {
  await invoke("faces_enable", { on: true });
  toast("Activado. Voy buscando caras poco a poco, sin internet.");
  await loadPhotos();
}
async function disableFaces() {
  const ok = await confirmDialog("¿Desactivar la agrupación por caras?",
    [["Se borrarán los nombres y grupos de personas que hay en la app. Tus fotos no se tocan."]], "Desactivar", null, false);
  if (!ok) return;
  await invoke("faces_enable", { on: false });
  await loadPhotos();
}
async function namePerson(per) {
  const name = await promptDialog(per.name ? "Cambiar nombre" : "¿Quién es?", per.name || "",
    per.kind ? "Escribe su nombre, por ejemplo «Luna» o «Toby»." : "Escribe su nombre, por ejemplo «Mamá» o «Lucía».");
  if (name === null) return;
  await invoke("person_rename", { id: per.id, name });
  await loadPhotos();
}
async function hidePerson(per) {
  await invoke("person_hide", { id: per.id, hidden: !per.hidden });
  if (!per.hidden) { toast("Persona oculta. La encontrarás al final de «Personas»."); return go({ kind: "personas" }); }
  await loadPhotos();
}
async function mergePerson(per) {
  // Personas con personas; gatos y perros entre ellos.
  const others = (S.persons || []).filter((p) => p.id !== per.id && !p.kind === !per.kind);
  if (!others.length) return toast(per.kind ? "No hay otros animales con los que juntarlo." : "No hay otras personas con las que juntarla.");
  const pick = await choose(per.kind ? "¿Con cuál es el mismo animal?" : "¿Con quién es la misma persona?", others.map((p) => ({
    icon: personIcon(p), img: p.cover, imgAlt: p.cover_thumb, label: personName(p), sub: `${p.photo_ids.length} fotos`, value: p.id,
  })), per.kind ? "Se juntarán sus fotos en uno solo." : "Se juntarán sus fotos en una sola persona.");
  if (pick == null) return;
  // Se queda el nombre que haya; si los dos tienen, el de la persona que estás viendo.
  const into = per.name || !others.find((p) => p.id === pick)?.name ? per.id : pick;
  const from = into === per.id ? pick : per.id;
  await invoke("person_merge", { into, from });
  await go({ kind: "persona", id: into });
}

function renderMyAlbums(v) {
  const A = S.myAlbums || [];
  v.append(el("div", { class: "section-head" }, el("h1", {}, "Álbumes"),
    el("button", { class: "btn primary", onclick: () => newMyAlbum([]) }, "Nuevo álbum")),
    el("p", { class: "muted" }, "Tus álbumes, con fotos de cualquier carpeta o unidad. Una foto puede estar en varios álbumes sin ocupar más espacio."));
  // Álbumes fijos: Favoritas y Vídeos (solo vistas del catálogo, sin copiar nada).
  const all = [...(S.byId?.values() || [])];
  const fixedCard = (kind, title, ico, list, unit) => {
    const cover = list.find((p) => p.thumb);
    const n = list.length;
    return el("button", { class: "card", onclick: () => go({ kind }) },
      el("div", { class: "cover" }, cover ? el("img", { src: fileSrc(cover.thumb), loading: "lazy", alt: "", class: cover.rotation ? `rot${cover.rotation}` : false }) : bigIcon(ico)),
      el("div", { class: "card-title" }, title),
      el("div", { class: "card-sub" }, `${n} ${unit}${n === 1 ? "" : "s"}`));
  };
  const byDate = (x, y) => (y.date || "").localeCompare(x.date || "");
  const fixed = [
    fixedCard("favoritas", "Favoritas", ICON.heart, all.filter((p) => p.favorite).sort(byDate), "foto"),
    fixedCard("videos", "Vídeos", ICON.play, all.filter((p) => p.kind === "video").sort(byDate), "vídeo"),
  ];
  if (!A.length) v.append(el("div", { class: "cards" }, fixed),
    el("p", { class: "hint" }, "Aún no tienes álbumes propios. Selecciona fotos y pulsa «Añadir a álbum», o crea uno aquí."));
  else v.append(el("div", { class: "cards" }, ...fixed, ...A.map(([id, name, ids]) => {
    const cover = ids.map((x) => S.byId.get(x)).find((p) => p && p.thumb);
    const n = ids.filter((x) => S.byId.has(x)).length;
    return el("button", { class: "card", onclick: () => go({ kind: "mialbum", id }) },
      el("div", { class: "cover" }, cover ? el("img", { src: fileSrc(cover.thumb), loading: "lazy", alt: "", class: cover.rotation ? `rot${cover.rotation}` : false }) : null),
      el("div", { class: "card-title" }, name),
      el("div", { class: "card-sub" }, `${n} foto${n === 1 ? "" : "s"}`));
  })));
  // Las carpetas que ya tienes (las mismas que ves en la galería del teléfono).
  const F = (S.folders || []).filter((f) => f.count > 0);
  v.append(el("h2", { class: "tools-sub" }, isMobile() ? "Álbumes del teléfono" : "Carpetas con fotos"),
    el("p", { class: "muted" }, "Tus carpetas de siempre, tal como están en el disco. Toca una para verla."));
  if (!F.length) v.append(el("p", { class: "hint" }, "Aún no hay carpetas. Pulsa «+» para añadir fotos."));
  else v.append(el("div", { class: "cards" }, F.map((f) => el("button", { class: "card", onclick: () => openFolders([f]) },
    el("div", { class: "cover" }, f.cover ? el("img", { src: fileSrc(f.cover), loading: "lazy", alt: "" }) : bigIcon(ICON.folder)),
    el("div", { class: "card-title" }, f.folder.split("/").pop() || f.volume_label),
    el("div", { class: "card-sub" }, `${f.count} foto${f.count === 1 ? "" : "s"}`,
      f.folder.includes("/") ? ` · ${f.folder.split("/").slice(-2, -1)[0]}` : "")))));
}
async function newMyAlbum(photoIds) {
  const name = await promptDialog("Nuevo álbum", "", "Ponle un nombre, por ejemplo «Cumpleaños de mamá».");
  if (!name || !name.trim()) return null;
  const id = await invoke("my_album_create", { name, photoIds });
  if (!photoIds.length) await go({ kind: "mialbum", id });
  return id;
}
async function renameMyAlbum(a) {
  const name = await promptDialog("Cambiar nombre", a[1], "");
  if (!name || !name.trim()) return;
  await invoke("my_album_edit", { id: a[0], name, add: [], remove: [], delete: false });
  await loadPhotos();
}
async function deleteMyAlbum(a) {
  if (!(await confirmDialog(`¿Borrar el álbum «${a[1]}»?`, [["Solo se borra el álbum. Las fotos no se tocan y siguen en su sitio."]], "Borrar álbum", null, false))) return;
  await invoke("my_album_edit", { id: a[0], name: null, add: [], remove: [], delete: true });
  await go({ kind: "albumes" });
}
async function selectionAlbum() {
  const ids = [...S.selected];
  if (S.view.kind === "persona") {
    const others = (S.persons || []).filter((x) => x.id !== S.view.id);
    const pick = await choose(ids.length === 1 ? "¿De quién es esta foto?" : "¿De quién son estas fotos?", [
      { icon: "M19 6.41 17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z", label: "No es esta persona", sub: "Solo se quitan de aquí", value: "__none" },
      ...NEW_WHO,
      ...others.map((x) => ({ icon: personIcon(x), img: x.cover, imgAlt: x.cover_thumb, label: personName(x), sub: `${x.photo_ids.length} fotos`, value: x.id })),
    ]);
    if (pick == null) return;
    if (pick === "__none") {
      for (const photoId of ids) await invoke("person_remove_photo", { id: S.view.id, photoId });
      clearSelection();
      await loadPhotos();
      return toast("Listo. Esas fotos ya no salen en esta persona. Las fotos no se han tocado.");
    }
    const to = await pickedPerson(pick);
    if (to == null) return;
    await invoke("person_add_photos", { to, from: S.view.id, photoIds: ids });
    clearSelection();
    await loadPhotos();
    const who = String(pick).startsWith("__new") ? (pick === "__new" ? "la persona nueva" : "su nuevo grupo") : (others.find((x) => x.id === pick)?.name || "esa persona");
    return toast(`Listo. Pasadas a ${who}. Las fotos no se han tocado.`);
  }
  if (S.view.kind === "mialbum") {
    await invoke("my_album_edit", { id: S.view.id, name: null, add: [], remove: ids, delete: false });
    clearSelection();
    await loadPhotos();
    return toast("Quitadas del álbum. Las fotos no se han borrado.");
  }
  const albums = await invoke("my_albums");
  const facesOn = (await invoke("faces_status").catch(() => null))?.enabled;
  const pick = await choose("¿A qué álbum?", [
    { icon: "M19 13h-6v6h-2v-6H5v-2h6V5h2v6h6z", label: "Nuevo álbum…", value: "__new" },
    facesOn ? { icon: ICON_PERSON, label: "A una persona…", sub: "Para que salgan en Personas", value: "__person" } : null,
    ...albums.map(([id, name, list]) => ({ label: name, sub: `${list.length} fotos`, value: id })),
  ].filter(Boolean));
  if (pick == null) return;
  if (pick === "__person") return safe(() => photosToPerson(ids));
  if (pick === "__new") {
    if (await newMyAlbum(ids) == null) return;
  } else {
    await invoke("my_album_edit", { id: pick, name: null, add: ids, remove: [], delete: false });
  }
  clearSelection();
  toast(ids.length === 1 ? "Añadida al álbum." : `${ids.length} fotos añadidas al álbum.`);
}

// ---------- recortar y mejorar (se guarda una copia; la original no se toca) ----------
const E = { img: null, photo: null, rot: 0, crop: null, ratio: 0, b: 100, c: 100, s: 100 };
async function openEditor() {
  const p = S.shown[S.viewerIndex];
  if (!p) return;
  if (p.kind === "video") return toast("Los vídeos no se pueden editar.");
  const buf = await invoke("read_original", { photoId: p.id }).catch((e) => { toast(String(e)); return null; });
  if (!buf) return;
  let img;
  try { img = await createImageBitmap(new Blob([buf]), { imageOrientation: "from-image" }); }
  catch {
    // HEIC, RAW…: se edita la copia JPEG que prepara la app (ya girada).
    try {
      const big = await invoke("preview_path", { photoId: p.id });
      const blob = await (await fetch(fileSrc(big))).blob();
      img = await createImageBitmap(blob, { imageOrientation: "none" });
    } catch { return toast("Este formato no se puede editar."); }
  }
  Object.assign(E, { img, photo: p, rot: p.rotation || 0, crop: { x: 0, y: 0, w: 1, h: 1 }, ratio: 0, b: 100, c: 100, s: 100 });
  ["b", "c", "s"].forEach((k) => ($(`e-${k}`).value = 100));
  $("editor").hidden = false;
  editorDraw();
}
function rotatedSize() {
  const t = E.rot % 180 !== 0;
  return t ? [E.img.height, E.img.width] : [E.img.width, E.img.height];
}
function renderRotated(ctx, scale, sx = 0, sy = 0) {
  // Dibuja la imagen girada E.rot, escalada, desplazada (-sx, -sy) en píxeles de la imagen girada.
  const [W, H] = rotatedSize();
  ctx.save();
  ctx.scale(scale, scale);
  ctx.translate(-sx, -sy);
  ctx.translate(W / 2, H / 2);
  ctx.rotate((E.rot * Math.PI) / 180);
  ctx.drawImage(E.img, -E.img.width / 2, -E.img.height / 2);
  ctx.restore();
}
const editFilter = () => `brightness(${E.b / 100}) contrast(${E.c / 100}) saturate(${E.s / 100})`;
function editorDraw() {
  const [W, H] = rotatedSize();
  const st = $("e-stage").getBoundingClientRect();
  const k = Math.min((st.width - 32) / W, (st.height - 32) / H, 1);
  const cv = $("e-canvas");
  cv.width = Math.round(W * k); cv.height = Math.round(H * k);
  const ctx = cv.getContext("2d");
  ctx.filter = editFilter();
  renderRotated(ctx, k);
  E.k = k;
  const c = E.crop, box = $("e-crop");
  Object.assign(box.style, { left: `${c.x * cv.width}px`, top: `${c.y * cv.height}px`, width: `${c.w * cv.width}px`, height: `${c.h * cv.height}px` });
  document.querySelectorAll("[data-ratio]").forEach((b) => b.classList.toggle("on", Number(b.dataset.ratio) === E.ratio));
}
function setRatio(r) {
  E.ratio = r;
  if (r) {
    const [W, H] = rotatedSize();
    let w = 1, h = (W / r) / H;
    if (h > 1) { h = 1; w = (H * r) / W; }
    E.crop = { x: (1 - w) / 2, y: (1 - h) / 2, w, h };
  } else E.crop = { x: 0, y: 0, w: 1, h: 1 };
  editorDraw();
}
function autoEnhance() {
  const cv = $("e-canvas");
  const tmp = document.createElement("canvas");
  tmp.width = 160; tmp.height = Math.max(1, Math.round((160 * cv.height) / cv.width));
  const t = tmp.getContext("2d");
  renderRotated(t, 160 / rotatedSize()[0]);
  const d = t.getImageData(0, 0, tmp.width, tmp.height).data;
  const hist = new Array(256).fill(0);
  let sum = 0, n = 0;
  for (let i = 0; i < d.length; i += 4) { const y = Math.round(0.299 * d[i] + 0.587 * d[i + 1] + 0.114 * d[i + 2]); hist[y]++; sum += y; n++; }
  const pct = (q) => { let acc = 0; for (let i = 0; i < 256; i++) { acc += hist[i]; if (acc >= q * n) return i; } return 255; };
  const lo = pct(0.02), hi = pct(0.98), mean = sum / n;
  E.c = Math.round(Math.min(140, Math.max(100, (100 * 200) / Math.max(80, hi - lo))));
  E.b = Math.round(Math.min(135, Math.max(85, (100 * 125) / Math.max(40, mean))));
  E.s = 112;
  $("e-b").value = E.b; $("e-c").value = E.c; $("e-s").value = E.s;
  editorDraw();
}
async function saveEdit() {
  const [W, H] = rotatedSize();
  const c = E.crop;
  const out = document.createElement("canvas");
  out.width = Math.max(1, Math.round(c.w * W)); out.height = Math.max(1, Math.round(c.h * H));
  const ctx = out.getContext("2d");
  ctx.filter = editFilter();
  renderRotated(ctx, 1, c.x * W, c.y * H);
  const blob = await new Promise((r) => out.toBlob(r, "image/jpeg", 0.92));
  if (!blob) return toast("No se pudo guardar.");
  $("e-save").disabled = true;
  const path = await invoke("save_edited_copy", new Uint8Array(await blob.arrayBuffer()), { headers: { "x-photo-id": String(E.photo.id) } })
    .catch((e) => { toast(String(e), 7000); return null; });
  $("e-save").disabled = false;
  if (!path) return;
  $("editor").hidden = true;
  setScanning(true);
  toast("Copia guardada junto a la original. La original no se ha tocado.", 6000);
}
(() => {
  const box = () => $("e-canvas").getBoundingClientRect();
  let drag = null;
  $("e-crop").addEventListener("pointerdown", (e) => {
    e.preventDefault();
    drag = { h: e.target.dataset.h || "move", x: e.clientX, y: e.clientY, c: { ...E.crop } };
    $("e-crop").setPointerCapture(e.pointerId);
  });
  $("e-crop").addEventListener("pointermove", (e) => {
    if (!drag) return;
    const b = box(), dx = (e.clientX - drag.x) / b.width, dy = (e.clientY - drag.y) / b.height;
    let { x, y, w, h } = drag.c;
    const min = 0.05;
    if (drag.h === "move") { x = Math.min(1 - w, Math.max(0, x + dx)); y = Math.min(1 - h, Math.max(0, y + dy)); }
    else {
      if (drag.h.includes("w")) { const nx = Math.min(x + w - min, Math.max(0, x + dx)); w += x - nx; x = nx; }
      if (drag.h.includes("e")) w = Math.min(1 - x, Math.max(min, w + dx));
      if (drag.h.includes("n")) { const ny = Math.min(y + h - min, Math.max(0, y + dy)); h += y - ny; y = ny; }
      if (drag.h.includes("s")) h = Math.min(1 - y, Math.max(min, h + dy));
      if (E.ratio) {
        const [W, H] = rotatedSize();
        const hh = (w * W) / E.ratio / H;
        if (y + hh <= 1) h = hh; else { h = 1 - y; w = (h * H * E.ratio) / W; }
      }
    }
    E.crop = { x, y, w, h };
    editorDraw();
  });
  const end = () => (drag = null);
  $("e-crop").addEventListener("pointerup", end);
  $("e-crop").addEventListener("pointercancel", end);
  document.querySelectorAll("[data-ratio]").forEach((b) => b.addEventListener("click", () => setRatio(Number(b.dataset.ratio))));
  $("e-rot").addEventListener("click", () => { E.rot = (E.rot + 90) % 360; setRatio(E.ratio); });
  $("e-auto").addEventListener("click", autoEnhance);
  $("e-reset").addEventListener("click", () => { Object.assign(E, { b: 100, c: 100, s: 100, rot: E.photo.rotation || 0 }); ["b", "c", "s"].forEach((k) => ($(`e-${k}`).value = 100)); setRatio(0); });
  ["b", "c", "s"].forEach((k) => $(`e-${k}`).addEventListener("input", (e) => { E[k] = Number(e.target.value); editorDraw(); }));
  $("e-cancel").addEventListener("click", () => ($("editor").hidden = true));
  $("e-save").addEventListener("click", () => safe(saveEdit));
  window.addEventListener("resize", () => { if (!$("editor").hidden) editorDraw(); });
})();

// ---------- herramientas ----------
function tgCardText() {
  const t = S.tg;
  if (!t || !t.configured) return "Guarda tus fotos cifradas en Telegram, sin límite de espacio";
  if (t.running) return "Copia en marcha…";
  return t.pending ? `${t.in_cloud} guardadas · ${t.pending} por subir` : `Al día · ${t.in_cloud} fotos y vídeos guardados, cifrados`;
}
function megaCardText() {
  const t = S.mega;
  if (!t || !t.configured) return "Otra opción: 20 GB gratis en MEGA, cifrado";
  if (t.running) return "Copia en marcha…";
  const free = t.total ? ` · quedan ${fmtSize(Math.max(0, t.total - t.used))}` : "";
  return t.pending ? `${t.in_cloud} guardadas · ${t.pending} por subir${free}` : `Al día · ${t.in_cloud} fotos y vídeos guardados${free}`;
}
function renderTools(v) {
  const sp = S.space?.report;
  const card = (iconPath, title, text, onclick, extra) => el("button", { class: "tool-card", onclick },
    el("span", { class: "tool-icon" }, icon(iconPath)),
    el("span", { class: "grow" }, el("strong", {}, title), el("span", { class: "muted" }, text)), extra || null);
  const T = [
    card("M16 1H4a2 2 0 0 0-2 2v14h2V3h12V1zm3 4H8a2 2 0 0 0-2 2v14c0 1.1.9 2 2 2h11a2 2 0 0 0 2-2V7a2 2 0 0 0-2-2zm0 16H8V7h11v14z",
      "Revisar y liberar espacio", sp ? `Repetidas, parecidas, borrosas, capturas y vídeos grandes · ${fmtSize(sp.duplicates_bytes + sp.blurry_bytes + sp.screenshots_bytes)}` : "Repetidas, parecidas, borrosas, capturas y vídeos grandes",
      () => go({ kind: "revisar" })),
    card("M19.35 10.04A7.49 7.49 0 0 0 12 4C9.11 4 6.6 5.64 5.35 8.04A5.994 5.994 0 0 0 0 14c0 3.31 2.69 6 6 6h13c2.76 0 5-2.24 5-5 0-2.64-2.05-4.78-4.65-4.96zM14 13v4h-4v-4H7l5-5 5 5h-3z",
      "Copia de seguridad", S.autoTargets?.length
        ? `Automática a ${S.autoTargets.map((t) => `«${t.label}»`).join(", ")} · última: ${sinceText(S.autoTargets.map((t) => t.last).filter(Boolean).sort().pop())}`
        : isMobile() ? "Copia tus fotos a la tarjeta SD; solo lo nuevo" : "Copia tus fotos a un pendrive o disco; solo lo nuevo", () => safe(backupFlow)),
    card(ICON_CLOUD, "Copia en Telegram (gratis)", tgCardText(), () => safe(telegramFlow)),
    card(ICON_MEGA, "Copia en MEGA (20 GB gratis)", megaCardText(), () => safe(megaFlow)),
    isMobile()
      ? card("M20 18c1.1 0 2-.9 2-2V6a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2v10c0 1.1.9 2 2 2H0v2h24v-2h-4zM4 6h16v10H4V6z", "Enviar al ordenador", "Pasa las fotos al PC por el WiFi de casa", () => safe(() => sendFlow([])))
      : card("M17 1H7a2 2 0 0 0-2 2v18a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V3a2 2 0 0 0-2-2zm0 18H7V5h10v14zm-5-3 4-4h-3V7h-2v5H8z", "Recibir del teléfono", "Guarda aquí las fotos del móvil por el WiFi de casa", () => safe(receiveFlow)),
    isMobile() ? null : card(ICON_GOOGLE, "Unir Google Fotos", "Trae las fotos de una o varias cuentas de Google, ordenadas y sin repetir", () => safe(takeoutFlow)),
    isMobile() && window.AppFotosAndroid?.lockAvailable ? card("M17.81 4.47c-.08 0-.16-.02-.23-.06C15.66 3.42 14 3 12.01 3c-1.98 0-3.86.47-5.57 1.41-.24.13-.54.04-.68-.2a.506.506 0 0 1 .2-.68C7.82 2.52 9.86 2 12.01 2c2.13 0 3.99.47 6.03 1.52.25.13.34.43.21.67a.49.49 0 0 1-.44.28zM3.5 9.72a.5.5 0 0 1-.41-.79c.99-1.4 2.25-2.5 3.75-3.27C9.98 4.04 14 4.03 17.15 5.65c1.5.77 2.76 1.86 3.75 3.25a.5.5 0 0 1-.12.7c-.23.16-.54.11-.7-.12a9.388 9.388 0 0 0-3.39-2.94c-2.87-1.47-6.54-1.47-9.4.01-1.36.7-2.5 1.7-3.4 2.96-.08.14-.23.21-.39.21zm6.25 12.07a.47.47 0 0 1-.35-.15c-.87-.87-1.34-1.43-2.01-2.64-.69-1.23-1.05-2.73-1.05-4.34 0-2.97 2.54-5.39 5.66-5.39s5.66 2.42 5.66 5.39c0 .28-.22.5-.5.5s-.5-.22-.5-.5c0-2.42-2.09-4.39-4.66-4.39-2.57 0-4.66 1.97-4.66 4.39 0 1.44.32 2.77.93 3.85.64 1.15 1.08 1.64 1.85 2.42.19.2.19.51 0 .71-.11.1-.24.15-.37.15z",
      "Bloqueo con huella", window.AppFotosAndroid.lockEnabled() ? "Activado: pide tu huella o PIN al abrir la app" : "Desactivado · pide tu huella o PIN al abrir la app",
      () => lockToggle()) : null,
    card(ICON.lock, "Carpeta privada", S.priv?.has_pin ? "Protegida con tu PIN" : "Esconde fotos con un PIN", () => go({ kind: "privada" })),
    isMobile() ? card("M6 19a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2V7H6v12zM19 4h-3.5l-1-1h-5l-1 1H5v2h14V4z", "Papelera",
      sp && sp.trash_count ? `${sp.trash_count} fotos · se borran solas a los 30 días` : "Fotos eliminadas en los últimos 30 días", () => go({ kind: "papelera" })) : null,
    card("M12.87 15.07l-2.54-2.51.03-.03A17.52 17.52 0 0 0 14.07 6H17V4h-7V2H8v2H1v2h11.17C11.5 7.92 10.44 9.75 9 11.35 8.07 10.32 7.3 9.19 6.69 8h-2c.73 1.63 1.73 3.17 2.98 4.56l-5.09 5.02L4 19l5-5 3.11 3.11.76-2.04zM18.5 10h-2L12 22h2l1.12-3h4.75L21 22h2l-4.5-12zm-2.62 7l1.62-4.33L19.12 17h-3.24z",
      "Idioma", LANG === "it" ? "Italiano" : "Español", () => safe(chooseLanguage)),
    isMobile() && window.AppFotosAndroid?.shareApp ? card("M18 16.08c-.76 0-1.44.3-1.96.77L8.91 12.7c.05-.23.09-.46.09-.7s-.04-.47-.09-.7l7.05-4.11A2.99 2.99 0 0 0 21 5a3 3 0 1 0-5.91.7L8.04 9.81A2.99 2.99 0 0 0 3 12a3 3 0 0 0 5.04 2.19l7.12 4.16c-.05.21-.08.43-.08.65A2.92 2.92 0 1 0 18 16.08z",
      "Compartir la app", "Mándala por WhatsApp para que otros la instalen", () => { window.AppFotosAndroid.shareApp(); toast("Preparando la app para compartir…"); }) : null,
    card("M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zm0 2c-2.7 0-8 1.3-8 4v2h16v-2c0-2.7-5.3-4-8-4z", "Personas",
      S.facesOn ? "Agrupar por caras: activado" : "Agrupar por caras (desactivado)", () => go({ kind: "personas" })),
  ];
  v.append(el("div", { class: "section-head" }, el("h1", {}, "Herramientas")),
    el("p", { class: "muted" }, "Para comprimir a ZIP, mover a otra unidad o añadir a un álbum: selecciona fotos y usa los botones de arriba."),
    el("div", { class: "tool-list" }, ...T.filter(Boolean)));
  if (isMobile() && S.volumes.length) {
    v.append(el("h2", { class: "tools-sub" }, "Almacenamiento"),
      el("div", { class: "tool-list" }, ...S.volumes.map((vol) => card(vol.removable ? ICON.sd : ICON.phone, vol.label,
        vol.connected ? `${vol.photo_count} fotos` : "No conectada", () => go({ kind: "unidad", id: vol.id })))));
  }
  v.append(el("p", { class: "hint", style: "margin-top:24px" }, $("version").textContent || ""));
}

// ---------- teléfono: bloqueo opcional con huella (desactivado por defecto) ----------
function lockToggle() {
  const A = window.AppFotosAndroid;
  if (!A.lockAvailable()) {
    return toast("Primero pon un bloqueo de pantalla en el teléfono (huella, PIN o patrón), en los Ajustes del teléfono.", 7000);
  }
  window.appLockChanged = (on) => {
    toast(on ? "Bloqueo activado: la app pedirá tu huella o PIN al abrirla." : "Bloqueo desactivado.");
    if (S.view.kind === "herramientas") renderView();
  };
  A.setLock(!A.lockEnabled());
}

// ---------- teléfono: zonas tapadas por la cámara y las barras ----------
function applyInsets() {
  const A = window.AppFotosAndroid;
  if (!A || !A.insets) return;
  let v = {};
  try { v = JSON.parse(A.insets() || "{}"); } catch {}
  if (v.top === undefined) { setTimeout(applyInsets, 300); return; }  // la vista aún no está lista
  const r = document.documentElement.style;
  for (const k of ["top", "bottom", "left", "right"]) r.setProperty(`--inset-${k}`, `${Math.round(v[k] || 0)}px`);
}

// ---------- idioma de la interfaz ----------
async function chooseLanguage() {
  const l = await choose("Idioma / Lingua", [
    { icon: "M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20zm6.9 6h-2.9a15.7 15.7 0 0 0-1.4-3.6A8 8 0 0 1 18.9 8zM12 4c.8 1.2 1.5 2.5 1.9 4h-3.8c.4-1.4 1.1-2.8 1.9-4zM4.3 14a8.2 8.2 0 0 1 0-4h3.4a16.5 16.5 0 0 0 0 4H4.3zm.8 2h3a15.7 15.7 0 0 0 1.3 3.6A8 8 0 0 1 5.1 16zm3-8h-3a8 8 0 0 1 4.3-3.6C8.8 5.5 8.4 6.7 8.1 8zM12 20c-.8-1.2-1.5-2.5-1.9-4h3.8c-.4 1.4-1.1 2.8-1.9 4zm2.3-6H9.7a14.7 14.7 0 0 1 0-4h4.6a14.7 14.7 0 0 1 0 4zm.3 5.6c.6-1.1 1.1-2.3 1.4-3.6h2.9a8 8 0 0 1-4.3 3.6zm1.8-5.6a16.5 16.5 0 0 0 0-4h3.4a8.2 8.2 0 0 1 0 4h-3.4z", label: "Español", sub: "", value: "es" },
    { icon: "M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20z", label: "Italiano", sub: "", value: "it" },
  ], "");
  if (l && l !== LANG) setLang(l);
}

// ---------- exportar un álbum (copia; las fotos no se mueven) ----------
async function exportAlbum(name, ids) {
  const how = await choose(`Exportar «${name}»`, [
    { icon: ICON.folder, label: "Copiar a una carpeta", sub: "Una carpeta nueva con el nombre del álbum", value: "folder" },
    { icon: "M20 6h-8l-2-2H4a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2zm-2 6h-2v2h2v2h-2v2h-2v-2h2v-2h-2v-2h2v-2h-2V8h2v2h2v2z", label: "Comprimir a ZIP", sub: "Un solo archivo, fácil de subir a Drive", value: "zip" },
  ], `${ids.length} foto${ids.length > 1 ? "s" : ""}. Se hace una copia: el álbum y las fotos originales no cambian.`);
  if (!how) return;
  if (how === "zip") return zipFlow(ids);
  let dest;
  if (isMobile()) {
    const roots = await invoke("storage_roots").catch(() => []);
    const pick = await choose("¿Dónde la guardo?", roots.map((r) => ({ icon: r.removable ? ICON.sd : ICON.phone, label: r.label, sub: "Carpeta «Pictures/Álbumes»", value: r.path })));
    if (!pick) return;
    dest = `${pick}/Pictures/Álbumes`;
  } else {
    dest = await invoke("plugin:dialog|open", { options: { directory: true, multiple: false, title: "¿Dónde creo la carpeta del álbum?" } }).catch(() => null);
    if (!dest) return;
  }
  await safe(async () => {
    await invoke("export_start", { photoIds: ids, dest, name });
    $("scanbar").hidden = false;
    $("scan-title").textContent = "Exportando…";
    $("scan-detail").textContent = "";
    $("scan-fill").style.width = "0";
    $("btn-add").disabled = true;
  });
}
listen("export-done", async (e) => {
  const d = e.payload;
  setScanning(false);
  if (d.error) return toast(`No se pudo exportar: ${d.error}`, 8000);
  mediaScan([d.folder]);
  const ok = await confirmDialog("Álbum exportado", [[`${d.copied} fotos copiadas${d.failed ? `, ${d.failed} fallaron` : ""}.`], [d.folder, "hint"]],
    isMobile() ? "Aceptar" : "Abrir la carpeta", null, false);
  if (ok && !isMobile()) safe(() => invoke("reveal", { path: d.folder }));
});

// ---------- aviso de poco espacio ----------
async function checkLowSpace() {
  const low = await invoke("low_space").catch(() => []);
  if (!low?.length) return;
  const list = pendingBanners.filter((b) => !b.key.startsWith("low-"));
  for (const l of low) {
    list.push({ key: `low-${l.label}`, text: `Queda poco espacio en «${l.label}»: ${fmtSize(l.free)} libres.`,
      actions: [["Liberar espacio", () => { S.dismissed.add(`low-${l.label}`); renderBanners(); S.reviewTab = "espacio"; go({ kind: "revisar" }); }, true]] });
  }
  renderBanners(list);
}

// ---------- comprimir a ZIP ----------
async function zipFlow(photoIds) {
  if (!photoIds.length) return;
  const now = new Date();
  const fname = `Fotos ${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, "0")}-${String(now.getDate()).padStart(2, "0")}.zip`;
  let dest;
  if (isMobile()) {
    const roots = await invoke("storage_roots").catch(() => []);
    const pick = await choose("¿Dónde guardo el ZIP?", roots.map((r) => ({
      icon: r.removable ? ICON.sd : ICON.phone, label: r.label, sub: `Carpeta «Download/AppFotos ZIP»`, value: r.path,
    })), `${photoIds.length} foto${photoIds.length > 1 ? "s" : ""}. Después podrás subirlo a Google Drive con «Compartir». Las fotos no se borran.`);
    if (!pick) return;
    dest = `${pick}/Download/AppFotos ZIP/${fname}`;
  } else {
    dest = await invoke("plugin:dialog|save", { options: { title: "Guardar ZIP", defaultPath: fname, filters: [{ name: "ZIP", extensions: ["zip"] }] } }).catch(() => null);
    if (!dest) return;
    if (!dest.toLowerCase().endsWith(".zip")) dest += ".zip";
  }
  await safe(async () => {
    await invoke("zip_start", { photoIds, dest });
    $("scanbar").hidden = false;
    $("scan-title").textContent = "Comprimiendo…";
    $("scan-detail").textContent = "";
    $("scan-fill").style.width = "0";
    $("btn-cancel").disabled = false;
    $("btn-add").disabled = true;
    clearSelection();
  });
}
listen("zip-progress", (e) => {
  const p = e.payload;
  $("scan-title").textContent = p.total ? `Comprimiendo ${Math.min(p.done + 1, p.total)} de ${p.total}` : "Comprimiendo…";
  $("scan-detail").textContent = p.current || "";
  $("scan-fill").style.width = p.total ? `${(100 * p.done) / p.total}%` : "0";
});
listen("zip-done", async (e) => {
  const { report: r, error } = e.payload;
  setScanning(false);
  if (error) return toast(`No se pudo crear el ZIP: ${error}`, 8000);
  if (r.cancelled) return toast("Cancelado. No se ha creado el ZIP.");
  mediaScan([r.path]);
  const saved = r.bytes_in > r.bytes_out ? ` (ahorro: ${fmtSize(r.bytes_in - r.bytes_out)})` : "";
  const paras = [
    [`${r.files} archivos · ${fmtSize(r.bytes_out)}${saved}.`],
    [r.path, "hint"],
    r.skipped ? [`${r.skipped} no se incluyeron porque están en una unidad desconectada.`] : null,
  ];
  if (Android) {
    if (await confirmDialog("ZIP creado", paras, "Compartir o subir a Drive", null, false)) {
      try { Android.share(JSON.stringify([r.path])); } catch (err) { toast(String(err)); }
    }
  } else {
    if (await confirmDialog("ZIP creado", paras, "Mostrar en el Explorador", null, false)) safe(() => invoke("reveal", { path: r.path }));
  }
});

// ---------- Google Fotos (Google Takeout) ----------
const ICON_GOOGLE = "M21.35 11.1H12v2.98h5.35c-.23 1.4-1.66 4.1-5.35 4.1-3.22 0-5.85-2.67-5.85-5.96S8.78 6.26 12 6.26c1.83 0 3.06.78 3.76 1.45l2.56-2.47C16.68 3.7 14.54 2.75 12 2.75 6.9 2.75 2.75 6.9 2.75 12S6.9 21.25 12 21.25c5.34 0 8.88-3.75 8.88-9.04 0-.6-.07-1.07-.15-1.53z";
async function takeoutFlow() {
  const url = "https://takeout.google.com/settings/takeout/custom/photos";
  const step = (n, text) => el("li", {}, el("strong", {}, `${n}. `), text);
  let folderInstead = false;
  const extra = el("div", { class: "takeout-guide" },
    el("ol", { class: "steps" },
      step(1, "Pulsa «Abrir Google Takeout» y entra con una de tus cuentas de Google. Ya sale marcado solo «Google Fotos»."),
      step(2, "Baja hasta el final y pulsa el botón azul para seguir. Deja «Enviar enlace de descarga por correo», «Exportar una vez», tipo «.zip» y tamaño «50 GB». Pulsa «Crear exportación»."),
      step(3, "Google te avisará por correo cuando esté lista (puede tardar unas horas o un par de días). Descarga todos los .zip al ordenador."),
      step(4, "Repite con tus otras cuentas: en Takeout, pulsa tu foto arriba a la derecha y elige la otra cuenta."),
      step(5, "Vuelve aquí y pulsa «Elegir los .zip»: la app los descomprime (una carpeta por cuenta) y añade las fotos."),
    ),
    el("p", { class: "hint" }, "La fecha y el lugar que guarda Google se leen de sus archivos .json, así todo queda bien ordenado. Una foto que esté en varias cuentas se ve una sola vez. Los .zip no se borran ni se cambian."),
    el("div", { class: "row-btns" },
      el("button", { class: "btn", onclick: (e) => { e.preventDefault(); invoke("plugin:opener|open_url", { url }).catch(() => toast(`Abre ${url} en el navegador`, 8000)); } }, icon(ICON_GOOGLE), "Abrir Google Takeout"),
      el("button", { class: "btn", onclick: (e) => { e.preventDefault(); folderInstead = true; $("c-cancel").click(); } }, icon(ICON.folder), "Ya los descomprimí: elegir carpeta"),
    ));
  const go = await confirmDialog("Unir tus cuentas de Google Fotos", [], "Elegir los .zip", extra, false);
  if (folderInstead) return pickFolder();
  if (!go) return;
  let zips = await invoke("plugin:dialog|open", {
    options: { multiple: true, title: "Elige los .zip de Google Takeout (de todas tus cuentas)", filters: [{ name: "ZIP de Google Takeout", extensions: ["zip"] }] },
  }).catch(() => null);
  if (!zips) return;
  if (!Array.isArray(zips)) zips = [zips];
  if (!zips.length) return;
  const okDest = await confirmDialog("¿Dónde guardo las fotos?", [
    [`${zips.length} archivo${zips.length > 1 ? "s" : ""} .zip.`],
    ["Elige una carpeta con espacio libre (lo mismo que ocupan los .zip), por ejemplo en un disco externo. Dentro se creará una carpeta por cada cuenta."],
  ], "Elegir carpeta", null, false);
  if (!okDest) return;
  const dest = await invoke("plugin:dialog|open", { options: { directory: true, multiple: false, title: "Carpeta para las fotos de Google" } }).catch(() => null);
  if (!dest) return;
  await safe(async () => {
    await invoke("takeout_extract", { zips, dest });
    $("scanbar").hidden = false;
    $("scan-title").textContent = "Descomprimiendo Google Fotos…";
    $("scan-detail").textContent = "Los .zip no se cambian.";
    $("scan-fill").style.width = "0";
    $("btn-cancel").disabled = false;
    $("btn-add").disabled = true;
  });
}
listen("takeout-progress", (e) => {
  const p = e.payload;
  $("scanbar").hidden = false;
  $("scan-title").textContent = p.total_bytes ? `Descomprimiendo Google Fotos: ${fmtSize(p.done_bytes)} de ${fmtSize(p.total_bytes)}` : "Descomprimiendo Google Fotos…";
  $("scan-detail").textContent = p.current || "";
  $("scan-fill").style.width = p.total_bytes ? `${(100 * p.done_bytes) / p.total_bytes}%` : "0";
});
listen("takeout-done", async (e) => {
  const { report: r, error } = e.payload;
  setScanning(false);
  if (error) return toast(`No se pudo descomprimir: ${error}`, 10000);
  if (r.bad_zips.length) toast(`No se pudieron abrir: ${r.bad_zips.join(", ")}. Puede que la descarga no terminara; vuelve a descargarlos.`, 12000);
  if (r.cancelled) return toast("Cancelado. Lo ya descomprimido se queda; si vuelves a empezar, sigue donde lo dejó.", 8000);
  if (!r.folders.length) return;
  await safe(async () => {
    await invoke("add_folders", { paths: r.folders });
    setScanning(true);
  });
});

// ---------- carpeta privada (con PIN) ----------
// Al salir de la app (minimizar, cambiar de app o apagar la pantalla) la
// carpeta privada se cierra: al volver hay que escribir el PIN otra vez.
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) return;
  invoke("private_lock").catch(() => {});
  if (S.priv) S.priv.open = false;
  if (S.view.kind === "privada") {
    closeViewer();
    clearSelection();
    S.photos = []; S.shown = [];
    renderView();
  }
});
function pinInput() {
  const i = el("input", { class: "input pin", type: "password", inputmode: "numeric", autocomplete: "off", maxlength: "12" });
  setTimeout(() => i.focus(), 0);
  i.addEventListener("keydown", (e) => { if (e.key === "Enter") $("c-ok").click(); });
  return i;
}
async function askPin(title, hint) {
  const i = pinInput();
  const ok = await confirmDialog(title, hint ? [[hint, "hint"]] : [], "Aceptar", i, false);
  return ok ? i.value.trim() : null;
}
async function createPin() {
  const a = await askPin("Crea un PIN", "4 números (o hasta 12 si quieres más seguridad). Si lo olvidas, no podrás abrir la carpeta privada.");
  if (a == null) return false;
  const b = await askPin("Repite el PIN");
  if (b == null) return false;
  if (a !== b) { toast("Los PIN no coinciden."); return false; }
  const ok = await invoke("private_set_pin", { current: null, pin: a }).then(() => true).catch((e) => { toast(String(e)); return false; });
  if (ok) { toast("PIN creado."); if (S.view.kind === "privada") await loadPhotos(); }
  return ok;
}
async function unlockPrivate() {
  const pin = await askPin("Carpeta privada", "Escribe tu PIN.");
  if (pin == null) return false;
  const ok = await invoke("private_unlock", { pin }).catch((e) => { toast(String(e), 6000); return null; });
  if (ok === null) return false;
  if (!ok) { toast("PIN incorrecto."); return false; }
  if (S.view.kind === "privada") await loadPhotos();
  return true;
}
async function changePin() {
  const cur = await askPin("PIN actual");
  if (cur == null) return;
  const a = await askPin("Nuevo PIN", "4 números (o hasta 12 si quieres más seguridad).");
  if (a == null) return;
  await safe(async () => { await invoke("private_set_pin", { current: cur, pin: a }); toast("PIN cambiado."); });
}
async function selectionPrivate() {
  const ids = [...S.selected];
  const st = await invoke("private_status");
  if (!st.has_pin && !(await createPin())) return;
  const out = S.view.kind === "privada";
  await invoke("set_private", { photoIds: ids, private: !out });
  clearSelection();
  await loadPhotos();
  toast(out ? "Sacadas de la carpeta privada." : (ids.length === 1 ? "Foto guardada en la carpeta privada." : `${ids.length} fotos guardadas en la carpeta privada.`));
}

// ---------- favoritas (solo una marca en el catálogo) ----------
async function setFavorite(ids, fav) {
  await invoke("set_favorite", { photoIds: ids, favorite: fav });
  await loadPhotos();
}
async function selectionFavorite() {
  const ids = [...S.selected];
  const all = new Map(S.photos.map((p) => [p.id, p]));
  const allFav = ids.every((id) => all.get(id)?.favorite);
  await setFavorite(ids, !allFav);
  toast(allFav ? "Quitadas de favoritas." : (ids.length === 1 ? "Añadida a favoritas." : `${ids.length} fotos añadidas a favoritas.`));
  clearSelection();
}
async function viewerFavorite() {
  const p = S.shown[S.viewerIndex];
  if (!p) return;
  await setFavorite([p.id], !p.favorite);
  if (S.view.kind === "favoritas" && p.favorite) {
    if (!S.shown.length) return closeViewer();
    S.viewerIndex = Math.min(S.viewerIndex, S.shown.length - 1);
  } else {
    const j = S.shown.findIndex((x) => x.id === p.id);
    if (j >= 0) S.viewerIndex = j;
  }
  await showCurrent();
}

// ---------- compartir (solo en el móvil) ----------
async function share(photoIds) {
  if (!Android) return;
  const paths = [];
  for (const id of photoIds) {
    const p = await invoke("original_path", { photoId: id }).catch(() => null);
    if (p) paths.push(p);
  }
  if (!paths.length) return toast("No se encuentra el archivo.");
  try { Android.share(JSON.stringify(paths)); } catch (e) { toast(String(e)); }
}

// ---------- mover a otra unidad (p. ej. memoria interna ↔ tarjeta SD) ----------
async function moveFlow(photoIds, fileIds = []) {
  await loadOverview();
  const dests = S.volumes.filter((v) => v.connected);
  if (!dests.length) return toast("Conecta la unidad para poder mover fotos.", 6000);
  const dest = dests.length === 1 ? dests[0] : await choose("¿A dónde quieres moverlas?", dests.map((v) => ({
    icon: v.removable ? (isMobile() ? ICON.sd : ICON.usb) : (isMobile() ? ICON.phone : ICON.disk),
    label: v.label, sub: v.mount_root, value: v,
  })));
  if (!dest) return;
  // Cómo se colocan en el destino
  const how = await choose("¿Cómo las coloco?", [
    { icon: ICON.folder, label: "En las mismas carpetas que ahora", sub: "Cada foto va a una carpeta con el mismo nombre", value: "same" },
    { icon: ICON.folder, label: "En una carpeta que elijo", sub: "Una carpeta que ya tienes o una nueva", value: "folder" },
    { icon: ICON.folder, label: "Ordenadas por año y mes", sub: "Por ejemplo «Fotos ordenadas/2025/08 agosto»", value: "bydate" },
  ], `Destino: ${dest.label}`);
  if (!how) return;
  const root = isMobile() ? "Pictures/" : "Fotos/";
  let layout = { kind: "same" }, where = "en carpetas con el mismo nombre que ahora";
  if (how === "folder") {
    const fl = (await invoke("folders").catch(() => [])).filter((f) => f.volume_id === dest.id && f.folder);
    const pick = await choose("¿En qué carpeta?", [
      { icon: "M19 13h-6v6h-2v-6H5v-2h6V5h2v6h6z", label: "Carpeta nueva…", sub: `Se crea en «${root.slice(0, -1)}»`, value: "\u0000new" },
      ...fl.map((f) => ({ icon: ICON.folder, label: f.folder.split("/").pop(), sub: `${f.folder} · ${f.count} fotos`, value: f.folder })),
    ]);
    if (!pick) return;
    let path = pick;
    if (pick === "\u0000new") {
      const name = await promptDialog("Carpeta nueva", "", "Ponle un nombre, por ejemplo «Viaje Canarias».");
      if (!name || !name.trim()) return;
      path = root + name.trim().replace(/[\\/]/g, " ");
    }
    layout = { kind: "folder", path };
    where = `a la carpeta «${path}»`;
  } else if (how === "bydate") {
    const base = root + "Fotos ordenadas";
    layout = { kind: "bydate", base, months: MESES.map((m, i) => `${String(i + 1).padStart(2, "0")} ${m}`) };
    where = `ordenadas por año y mes en «${base}»`;
  }
  const plan = await invoke("move_plan", { photoIds, fileIds, destVolume: dest.id, layout }).catch((e) => { toast(String(e)); return null; });
  if (!plan) return;
  if (!plan.files) {
    return toast(plan.already_there ? `Ya están en «${dest.label}».` : "Esas fotos están en una unidad desconectada.");
  }
  const paras = [
    [`Se moverá${plan.files > 1 ? "n" : ""} ${plan.files} archivo${plan.files > 1 ? "s" : ""} (${fmtSize(plan.bytes)}) a «${dest.label}», ${where}.`],
    ["Cada foto se copia, se comprueba que la copia es idéntica y solo entonces se quita del sitio original. Si algo falla, el original se queda donde estaba."],
    plan.already_there ? [`${plan.already_there} ya están en «${dest.label}» y no se tocan.`] : null,
    plan.offline ? [`${plan.offline} están en una unidad desconectada y no se moverán ahora.`] : null,
    plan.dest_free != null ? [`Espacio libre en «${dest.label}»: ${fmtSize(plan.dest_free)}.`, plan.fits ? "hint" : "warn-text"] : null,
    plan.fits ? null : ["No hay espacio suficiente. Elige menos fotos o libera espacio primero.", "warn-text"],
  ];
  if (!plan.fits) return confirmDialog("No cabe", paras, "Entendido", null, false);
  const ok = await confirmDialog(`¿Mover ${plan.files} archivo${plan.files > 1 ? "s" : ""}?`, paras, "Mover", null, false);
  if (!ok) return;
  await safe(async () => {
    await invoke("move_start", { photoIds, fileIds, destVolume: dest.id, layout });
    $("scanbar").hidden = false;
    $("scan-title").textContent = "Moviendo fotos…";
    $("scan-detail").textContent = "No saques la tarjeta ni desconectes la unidad.";
    $("scan-fill").style.width = "0";
    $("btn-cancel").disabled = false;
    $("btn-add").disabled = true;
    clearSelection();
  });
}

/// Lista de opciones grandes (para el móvil y para elegir destino).
function choose(title, items, hint) {
  return new Promise((resolve) => {
    let picked = null;
    const list = el("div", { class: "choices" }, ...items.map((it) => el("button", {
      class: `choice${it.indent ? " indent" : ""}`,
      onclick: () => { picked = it.value; $("c-cancel").click(); },
    }, it.img ? faceImg({ cover: it.img, cover_thumb: it.imgAlt }, "choice-img") : icon(it.icon || ICON.folder), el("span", { class: "grow" }, el("span", {}, it.label), it.sub ? el("span", { class: "sub" }, it.sub) : null))));
    confirmDialog(title, hint ? [[hint, "hint"]] : [], "", list, false).then(() => resolve(picked));
    $("c-ok").hidden = true;
    const restore = () => { $("c-ok").hidden = false; };
    const obs = new MutationObserver(() => { if ($("confirm").hidden) { restore(); obs.disconnect(); } });
    obs.observe($("confirm"), { attributes: true });
  });
}

// ---------- papelera de la app (móvil): 30 días ----------
function renderTrash(v) {
  const items = S.trash.items;
  const sel = S.trashSel;
  v.append(el("div", { class: "section-head" }, el("h1", {}, "Papelera"),
    items.length ? el("button", { class: "btn ghost", onclick: emptyTrash }, "Vaciar papelera") : null));
  v.append(el("p", { class: "muted" }, "Las fotos que eliminas se quedan aquí 30 días por si te arrepientes. Después se borran solas."));
  if (!items.length) return v.append(el("div", { class: "empty" }, bigIcon("M6 19a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2V7H6v12zM19 4h-3.5l-1-1h-5l-1 1H5v2h14V4z"), el("h2", {}, "La papelera está vacía")));
  if (sel.size) {
    v.append(el("div", { class: "sortbar" },
      el("strong", {}, `${sel.size} seleccionada${sel.size > 1 ? "s" : ""}`), el("span", { class: "grow" }),
      el("button", { class: "btn primary", onclick: () => restoreTrash([...sel]) }, icon(ICON.restore), "Restaurar"),
      el("button", { class: "btn danger", onclick: () => purgeTrash([...sel]) }, "Borrar ya")));
  } else {
    v.append(el("div", { class: "sortbar" }, el("span", { class: "muted" }, "Toca las fotos para elegir cuáles restaurar."), el("span", { class: "grow" }),
      el("button", { class: "btn small", onclick: () => { items.forEach((x) => sel.add(x.file_id)); renderView(); } }, `Seleccionar todo (${items.length})`)));
  }
  const grid = el("div", { class: "grid selecting" });
  for (const it of items) {
    const p = it.photo || { id: -it.file_id, name: it.name, kind: "image", rotation: 0 };
    const t = tile({ ...p, name: it.name, favorite: false, date_approx: false, offline: false }, -1);
    t.dataset.id = "";
    t.classList.toggle("selected", sel.has(it.file_id));
    t.onclick = () => { sel.has(it.file_id) ? sel.delete(it.file_id) : sel.add(it.file_id); renderView(); };
    t.querySelector(".check").onclick = (e) => { e.stopPropagation(); t.onclick(); };
    t.append(el("span", { class: "badges" }, el("span", { class: "badge" }, it.days_left === 1 ? "1 día" : `${it.days_left} días`)));
    grid.append(t);
  }
  v.append(grid);
}
async function restoreTrash(ids) {
  const r = await invoke("trash_restore", { fileIds: ids }).catch((e) => { toast(String(e)); return null; });
  if (!r) return;
  mediaScan(r.paths);
  S.trashSel.clear();
  await loadPhotos();
  toast(r.failed.length ? `Restauradas ${r.done}. Fallaron ${r.failed.length}: ${r.failed[0]}` : (r.done === 1 ? "Restaurada en su carpeta original." : `${r.done} fotos restauradas en su carpeta original.`), 6000);
}
async function purgeTrash(ids) {
  const n = ids ? ids.length : S.trash.items.length;
  const ok = await confirmDialog(`¿Eliminar para siempre ${n === 1 ? "esta foto" : `${n} fotos`}?`,
    [["No se podrán recuperar."]], "Eliminar para siempre");
  if (!ok) return;
  await safe(async () => {
    await invoke("trash_purge", { fileIds: ids });
    S.trashSel.clear();
    await loadPhotos();
    toast("Eliminadas definitivamente.");
  });
}
const emptyTrash = () => purgeTrash(null);

// ---------- liberar espacio ----------
function renderSpace(v) {
  const sp = S.space;
  if (!sp) return v.append(el("p", { class: "muted" }, "No se pudo calcular."));
  const r = sp.report;
  const card = (title, size, text, tabId) => el("button", { class: "space-card", onclick: () => { S.reviewTab = tabId; loadPhotos(); } },
    el("div", { class: "size" }, fmtSize(size)), el("strong", {}, title), el("span", { class: "muted" }, text));
  v.append(el("div", { class: "space-free" }, ...sp.free.map(([label, free]) =>
    el("div", {}, el("strong", {}, label), el("span", { class: "muted" }, free != null ? ` · ${fmtSize(free)} libres` : "")))));
  v.append(el("div", { class: "space-cards" },
    card("Copias repetidas", r.duplicates_bytes, `${r.duplicates_files} copias de fotos que ya tienes en otro sitio`, "duplicadas"),
    card("Fotos borrosas", r.blurry_bytes, `${r.blurry_count} fotos que parecen movidas o desenfocadas`, "borrosas"),
    card("Capturas de pantalla", r.screenshots_bytes, `${r.screenshots_count} capturas. Tú eliges cuáles borrar`, "capturas"),
    card("Vídeos grandes", r.big_videos.reduce((a, [, b]) => a + b, 0), `${r.big_videos.length} vídeos de más de 100 MB`, "videos"),
    isMobile() && r.trash_count ? el("button", { class: "space-card", onclick: () => go({ kind: "papelera" }) },
      el("div", { class: "size" }, fmtSize(r.trash_bytes)), el("strong", {}, "Papelera"), el("span", { class: "muted" }, `${r.trash_count} fotos esperando a borrarse`)) : null,
  ));
  if (S.volumes.filter((x) => x.connected).length > 1 && isMobile()) {
    v.append(el("p", { class: "hint" }, "Consejo: si la memoria interna está llena, selecciona fotos y usa «Mover a…» para pasarlas a la tarjeta SD."));
  }
}

// ---------- añadir y escanear ----------
async function pickFolder() {
  if (isMobile()) return pickMobile();
  const path = await invoke("plugin:dialog|open", {
    options: { directory: true, multiple: false, title: "Elige una carpeta, un pendrive o un disco" },
  }).catch(() => null);
  if (!path) return;
  await safe(async () => {
    await invoke("add_folder", { path });
    setScanning(true);
  });
}

async function pickMobile() {
  if (Android && Android.hasAllFilesAccess && !Android.hasAllFilesAccess()) {
    const ok = await confirmDialog("Permiso para ver tus fotos", [
      ["App Fotos necesita «Acceso a todos los archivos» para ver las fotos de la memoria interna y de la tarjeta SD, y para poder moverlas."],
      ["Se abrirá Ajustes: activa el interruptor y vuelve a la app."],
    ], "Abrir Ajustes", null, false);
    if (ok) Android.requestAllFilesAccess();
    return;
  }
  const roots = await invoke("storage_roots").catch(() => []);
  const items = [];
  for (const r of roots) {
    items.push({ icon: r.removable ? ICON.sd : ICON.phone, label: `Todo: ${r.label}`, sub: "Todas las fotos y vídeos", value: r.path });
    for (const [label, path] of r.common) items.push({ icon: ICON.folder, label, sub: r.label, value: path, indent: true });
  }
  const path = await choose("¿Qué fotos quieres ver?", items, "Puedes añadir más después. Las fotos no se mueven ni se copian.");
  if (!path) return;
  await safe(async () => {
    await invoke("add_folder", { path });
    setScanning(true);
  });
}

listen("move-progress", (e) => {
  const p = e.payload;
  $("scan-title").textContent = p.total ? `Moviendo ${Math.min(p.done + 1, p.total)} de ${p.total}` : "Moviendo…";
  $("scan-detail").textContent = p.current || "";
  $("scan-fill").style.width = p.total ? `${(100 * p.done) / p.total}%` : "0";
});
listen("move-done", async (e) => {
  const { report, error } = e.payload;
  setScanning(false);
  await loadOverview();
  await loadPhotos();
  if (error) return toast(`No se pudo mover: ${error}`, 8000);
  mediaScan(report.changed_paths);
  const parts = [`${report.moved + report.merged} movidas`];
  if (report.merged) parts.push(`${report.merged} ya estaban allí (se quitó la copia repetida)`);
  if (report.failed.length) parts.push(`${report.failed.length} no se pudieron mover y siguen en su sitio`);
  toast(`${report.cancelled ? "Cancelado" : "Listo"}: ${parts.join(", ")}.`, 8000);
});

function setScanning(on) {
  const wasHidden = $("scanbar").hidden;
  $("scanbar").hidden = !on;
  $("btn-add").disabled = on;
  if (on && wasHidden && !S.backupRunning) {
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
  const { reports, error, quiet } = e.payload;
  const sum = (k) => reports.reduce((a, r) => a + r[k], 0);
  const changed = sum("added") + sum("updated") + sum("duplicates") + sum("missing") > 0;
  if (changed) dropTimelineCache();
  if (quiet) {
    // Búsqueda automática: solo se nota si hay algo nuevo.
    if (!changed) return;
    await safe(loadOverview);
    if ($("viewer").hidden && !S.selected.size) await safe(loadPhotos);
    invoke("content_start").catch(() => {});
    invoke("faces_start").catch(() => {});
    const n = sum("added");
    if (n) toast(n === 1 ? "Se ha añadido 1 foto nueva." : `Se han añadido ${n} fotos nuevas.`, 5000);
    return;
  }
  setScanning(false);
  await loadOverview();
  await loadPhotos();
  invoke("content_start").catch(() => {});
  invoke("faces_start").catch(() => {});
  telegramAuto(3000);
  megaAuto(6000);
  if (error) return toast(`No se pudo terminar: ${error}`, 8000);
  const parts = [];
  if (sum("added")) parts.push(`${sum("added")} nuevas`);
  if (sum("updated")) parts.push(`${sum("updated")} actualizadas`);
  if (sum("duplicates")) parts.push(`${sum("duplicates")} repetidas (se muestran una vez)`);
  if (sum("unreadable")) parts.push(`${sum("unreadable")} no se pudieron leer`);
  if (sum("missing")) parts.push(`${sum("missing")} ya no están en la carpeta`);
  const cancelled = reports.some((r) => r.cancelled);
  toast(`${cancelled ? "Escaneo cancelado" : "Listo"}: ${parts.length ? parts.join(", ") : "sin cambios"}.`, 7000);
  renderBanners([]);
  if (!cancelled && sum("added")) setTimeout(autoBackupCheck, 1500);
});

// ---------- fotos nuevas, solas ----------
let lastAutoScan = 0;
async function autoScan(force = false) {
  const now = Date.now();
  if (!force && now - lastAutoScan < 10 * 1000) return;  // como mucho una vez cada 10 s
  if (!$("scanbar").hidden) return;  // ya hay un escaneo a la vista
  lastAutoScan = now;
  await invoke("auto_scan").catch(() => {});
}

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
  if (before !== after) { dropTimelineCache(); await loadPhotos(); }

  const list = pendingBanners.filter((b) => !S.dismissed.has(b.key));
  for (const v of r.reconnected) {
    S.dismissed.delete(`vol-${v.id}`);
    list.push({
      key: `vol-${v.id}`,
      text: `Se ha conectado «${v.label}» (${v.mount_root}). Ya está en tu catálogo; si tiene fotos nuevas se añaden solas.`,
      actions: [
        ["Abrir su catálogo", () => { S.dismissed.add(`vol-${v.id}`); renderBanners(); go({ kind: "unidad", id: v.id }); }, true],
      ],
    });
  }
  // Unidades presentes ahora: si aparece una nueva, mirar si toca copia automática.
  S.newRemovable = r.new_removable;
  const keys = new Set([...S.volumes.filter((v) => v.connected).map((v) => v.key), ...r.new_removable.map((v) => v.key)]);
  const appeared = [...keys].some((k) => !(S.presentKeys || new Set()).has(k));
  S.presentKeys = keys;
  const backupKeys = new Set((S.autoTargets || []).map((t) => t.key));
  if (appeared && backupKeys.size) setTimeout(autoBackupCheck, 1000);
  if (r.reconnected.length) setTimeout(() => autoScan(true), 1500);
  for (const v of r.new_removable) {
    if (backupKeys.has(v.key)) continue; // es el disco de las copias: no ofrecer «añadir sus fotos»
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
$("v-media").addEventListener("click", () => { if (SS.on) ssShowControls(); });
$("sel-clear").addEventListener("click", clearSelection);
$("sel-rotate").addEventListener("click", () => safe(() => rotate([...S.selected])));
$("sel-fav").addEventListener("click", () => safe(selectionFavorite));
$("nav-backup").addEventListener("click", () => safe(backupFlow));
$("nav-send").addEventListener("click", () => safe(() => sendFlow([])));
$("nav-receive").addEventListener("click", () => safe(receiveFlow));
$("sel-private").addEventListener("click", () => safe(selectionPrivate));
$("sel-zip").addEventListener("click", () => safe(() => zipFlow([...S.selected])));
$("sel-album").addEventListener("click", () => safe(selectionAlbum));
$("person-move").addEventListener("click", () => safe(selectionAlbum));
$("sel-share").addEventListener("click", () => safe(() => share([...S.selected])));
$("sel-move").addEventListener("click", () => safe(() => moveFlow([...S.selected])));
$("v-fav").addEventListener("click", () => safe(viewerFavorite));
$("v-edit").addEventListener("click", () => safe(openEditor));
$("v-share").addEventListener("click", () => { const p = S.shown[S.viewerIndex]; if (p) safe(() => share([p.id])); });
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
  if (!$("confirm").hidden || !$("editor").hidden) return;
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
  else if (e.key.toLowerCase() === "f") safe(viewerFavorite);
  else if (e.key.toLowerCase() === "e") safe(openEditor);
  else if (e.key === "ArrowLeft") step(-1);
  else if (e.key === "ArrowRight") step(1);
  else if (e.key.toLowerCase() === "i") $("viewer").classList.toggle("with-info");
});

// ---------- inicio ----------
(async () => {
  invoke("version").then((v) => { if (v) $("version").textContent = `Versión ${v}`; }).catch(() => {});
  S.platform = await invoke("platform").catch(() => "windows");
  document.body.classList.toggle("mobile", isMobile());
  applyInsets();
  window.addEventListener("resize", () => setTimeout(applyInsets, 150));
  if (isMobile()) {
    // Foto abierta desde otra app («Abrir con App Fotos»).
    const checkOpened = () => {
      let f = "";
      try { f = Android && Android.takeOpenedFile ? Android.takeOpenedFile() : ""; } catch {}
      if (!f) return;
      const isVid = /\.(mp4|3gp|webm|mkv|mov)$/i.test(f);
      S.shown = [{ id: -1, name: "Foto abierta", kind: isVid ? "video" : "image", date: null, rotation: 0, thumb: null, offline: false, favorite: false, _path: f }];
      S.viewerIndex = 0;
      $("viewer").hidden = false;
      $("v-media").replaceChildren(isVid ? el("video", { src: fileSrc(f), controls: true, autoplay: true }) : el("img", { src: fileSrc(f), alt: "" }));
      $("v-title").textContent = "Foto abierta desde otra app";
      $("v-prev").disabled = $("v-next").disabled = true;
      ["v-fav", "v-share", "v-edit", "v-rotate", "v-delete", "v-info-toggle"].forEach((id) => ($(id).hidden = true));
      const restore = new MutationObserver(() => {
        if ($("viewer").hidden) { ["v-fav", "v-share", "v-edit", "v-rotate", "v-delete", "v-info-toggle"].forEach((id) => ($(id).hidden = false)); restore.disconnect(); safe(loadPhotos); }
      });
      restore.observe($("viewer"), { attributes: true });
    };
    [600, 1500, 3000].forEach((ms) => setTimeout(checkOpened, ms));
    document.addEventListener("visibilitychange", () => { if (!document.hidden) setTimeout(checkOpened, 400); });
    $("search").placeholder = "Buscar: vídeos, 2025, Roma…";
    // Al volver de Ajustes (permiso), recargar.
    document.addEventListener("visibilitychange", () => { if (!document.hidden) safe(loadOverview); });
  }
  // Fotos nuevas en las carpetas ya añadidas: se buscan solas al abrir la app,
  // al volver a ella y cada pocos minutos. Solo se leen los archivos nuevos.
  // Se programa lo primero, para que nada de lo que viene después lo impida.
  setTimeout(() => autoScan(true), 1500);
  setInterval(() => autoScan(), (isMobile() ? 3 : 10) * 60 * 1000);
  // Al volver a la app (p. ej. después de hacer fotos con la cámara) se
  // busca siempre, aunque la última búsqueda fuera hace pocos segundos.
  let hiddenAt = 0;
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) { hiddenAt = Date.now(); return; }
    const away = hiddenAt && Date.now() - hiddenAt > 3000;
    setTimeout(() => autoScan(away), 300);
  });
  window.addEventListener("focus", () => autoScan());
  await safe(loadOverview);
  await safe(loadPhotos);
  await safe(loadAutoTargets);
  await checkDrives().catch(() => {});
  setInterval(() => checkDrives().catch(() => {}), 4000);
  // Al volver a la app (móvil) también se mira si toca copia automática.
  document.addEventListener("visibilitychange", () => { if (!document.hidden && isMobile()) setTimeout(autoBackupCheck, 2000); });
  await checkLowSpace();
  invoke("content_start").catch(() => {});
  invoke("faces_start").catch(() => {});
  setInterval(checkLowSpace, 10 * 60 * 1000);
  telegramAuto();
  megaAuto();
})();
