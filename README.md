# App Fotos

Explorador de fotos para Windows 11, en español, al estilo de Google Fotos.
Funciona sin conexión, es gratis y trabaja con fotos del ordenador, pendrives y
discos externos.

## Regla principal

Los originales **nunca** se mueven, renombran, copian ni modifican. Las
carpetas de origen solo se leen. Girar una foto o corregir su fecha se guarda
solo en el catálogo.

Única excepción, pedida expresamente: **Eliminar**. La usuaria puede elegir
fotos y, tras confirmarlo, la app las envía a la Papelera de Windows (en
pendrives y discos externos, donde Windows no tiene Papelera, avisa de que el
borrado es definitivo). «Quitar del catálogo» una unidad no borra nada. El catálogo (`catalogo.db`) y las
miniaturas se guardan en `%LOCALAPPDATA%\AppFotos`.

## Estado

- [x] Paso 1: catálogo y escaneo seguro (`crates/fotos-core`)
  - Unidades reconocidas por número de serie del volumen, no por la letra.
  - Escaneo incremental de solo lectura, con progreso y cancelación.
  - Fecha EXIF → fecha en el nombre (Android/WhatsApp) → fecha del archivo
    (estas dos marcadas como aproximadas). Corrección solo en el catálogo.
  - GPS desde EXIF.
  - Sin duplicados: la misma foto en varias ubicaciones se ve una sola vez.
  - Archivos ilegibles registrados sin detener el escaneo.
- [x] Paso 2: interfaz al estilo Google Fotos (Tauri, carpeta `src-tauri` + `ui`)
  - Línea de tiempo por mes y día, búsqueda por nombre y fecha, vista por unidad.
  - Visor con anterior/siguiente (flechas del teclado), ruta original y
    «Abrir ubicación en el Explorador». Corrección de fecha solo en el catálogo.
  - Aviso al conectar un pendrive: abrir su catálogo o añadirlo por primera vez.
- [x] Sección «Revisar»: duplicadas y borrosas. La app solo las señala; nunca borra.
- [x] Paso 3a: lugares y álbumes virtuales
  - Nombre del lugar sin conexión con GeoNames (ciudades de más de 1000
    habitantes, CC BY 4.0, incluida en la app mediante `reverse_geocoder`).
  - Álbumes por viaje: GPS a menos de 30 km y sin huecos de más de 36 h,
    p. ej. «Belluno · 12–14 agosto 2025». Visitas lejanas en el tiempo, aparte.
  - Fotos sin GPS entre dos fotos del mismo álbum (≤ 6 h): se sugieren y la
    usuaria confirma o descarta. Nunca se inventa una ubicación.
  - Renombrar, dividir y unir álbumes; los nuevos escaneos respetan los cambios.
  - Vista «Carpetas» con selección de varias y orden por fecha o por lugar.
- [ ] Paso 3b: caras (opcional, sin conexión)
- [ ] Paso 4: pruebas e instalador para Windows

## Pruebas

```
cargo test -p fotos-core
```

`tests/originales_intactos.rs` comprueba con fotos de ejemplo que escanear y
organizar conserva rutas, contenido y fechas de modificación de los originales,
y que un pendrive desconectado y reconectado con otra letra recupera su
catálogo sin duplicados.

## Instalador

Cada cambio en `main` compila el instalador de Windows en GitHub Actions
(workflow «Instalador Windows»). Se descarga desde la pestaña *Actions*, en el
apartado *Artifacts* de la última ejecución.

Para compilarlo en local en Windows: `npx @tauri-apps/cli@2 build`.
