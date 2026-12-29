# Ofertas Rosario: contexto del proyecto

Referencia técnica del proyecto: stack, reglas y cómo se lee cada fuente. Dónde estamos, qué falta y las decisiones tomadas están en `STATUS.md` (raíz del repo). El brief (`docs/brief.md`) explica el porqué.

Última actualización: 05/12/2026.

## Stack

| Parte | Tecnología |
| --- | --- |
| Scrapers, detector y generación del sitio | Rust 2024 (`tokio`, `reqwest` 0.13, `scraper`, `serde`, `regex`, `chrono`, `toml`, `minijinja` para las plantillas HTML) |
| TLS | rustls para todo, salvo DAR: su IIS 8.5 solo ofrece `ECDHE-RSA-AES256-SHA384` (CBC), que rustls no implementa. DAR usa OpenSSL compilado dentro del binario (`native-tls-vendored`), sin depender de paquetes del sistema. |
| Frontend | HTML generado por Rust + JS plano, sin framework ni bundler |
| PWA | `manifest.webmanifest` + `sw.js` |
| Hosting | Cloudflare Workers con static assets, `wrangler deploy` |
| Corrida diaria | GitHub Actions: `daily.yml` scrapea las cinco cadenas y publica; lo dispara a las 12:00 (hora argentina) el Worker `ofertas-rosario-cron` (`cron/`, Cron Trigger `0 15 * * *` UTC, llama a la API `workflow_dispatch` con un token fine-grained). Cada hora de 13:00 a 20:00 (`0 16-23 * * *` UTC) el mismo Worker busca la última corrida de hoy de `daily.yml` en `main` (`cron/src/retry.js`): si terminó en `failure` llama a `POST /actions/runs/{id}/rerun-failed-jobs`, si no hay ninguna la dispara, y si sigue corriendo o salió bien no hace nada; en `daily.yml` los issues se abren recién desde las 20:00 (`retried_later`). El Worker lo publica `deploy-cron.yml` al mergear cambios de `cron/` en `main`. A mano siguen un workflow de scrape por cadena (`scrape-<cadena>.yml`, commitea su archivo de `data/`) y uno de deploy (`deploy.yml`: genera `dist/` desde `main` y hace `wrangler deploy` con token de API) |
| Avisos | Web Push (VAPID, RFC 8292) sin contenido desde el Worker `ofertas-rosario-cron` (`cron/src/push.js`): `POST /suscripcion` (`endpoint`, `saved`, `onOffer`), `POST /baja`, `POST /novedades` (lo que volvió, para el texto de la notificación), solo desde el origen del sitio. KV `SUBSCRIPTIONS`: clave `sub:` + SHA-256 del endpoint; valor `endpoint`, `saved`, `onOffer`, `lastReturned`. Cron `30 15 * * *` UTC (12:30): lee `/datos/buscar.json` publicado y avisa a quien tenga un guardado en oferta que antes no estaba; 404/410 del servicio de push borra la suscripción. Endpoints aceptados: FCM, Mozilla, Apple y Windows. El sitio toma `push_url` y `vapid_public_key` de `config/site.toml` (CSP `connect-src` y `__PUSH_URL__` de `sw.js` se arman en el build) |
| Tests | `cargo test` con respuestas de muestra guardadas; `node --test cron/` para el Worker |

Entorno de desarrollo: Rust estable (probado con 1.99.1) en Linux; en Windows, WSL. Los comandos están en `STATUS.md`.

## Formato de los datos

- `data/offers/<cadena>.json`: un array con un objeto `Offer` por línea, ordenado por `id`. Así el commit diario solo muestra cambios reales de precio.
- Los precios van en **centavos** (`price`, `list_price`), enteros, para evitar errores de redondeo.
- Campos de `Offer`: `chain`, `store`, `id` (id propio de la cadena), `ean`, `name`, `price`, `list_price`, `discount_pct`, `promo`, `url`, `image`, `source` (`web`), `category` (id de categoría del sitio; no está en DAR, La Gallega ni en los datos anteriores a v0.1.1).
- Categorías: las define `[[categories]]` en `config/stores.toml` (id, nombre y de dónde sale en cada cadena). Se asignan al scrapear: Carrefour por el slug de categoría que se está leyendo (si un producto sale en dos, gana el primero de `carrefour.categories`); Coto por `allAncestors.displayName`, que es un conjunto de nombres sin orden (sección, subcategorías y "CotoDigital"): primero se buscan subcategorías (`coto`), después secciones (`coto_section`), y gana la primera categoría de la lista que coincide. Coto avisa en el log cuántas ofertas quedaron sin categoría. Árbol de Coto revisado el 21/11/2026: secciones Almacén, Bebidas, Frescos, Congelados, Limpieza y Perfumería (más las excluidas); "Galletitas" está dentro de "Panaderia" y "Hamburguesas y Milanesas" dentro de Congelados. Jumbo, como Coto: por sus rutas de categoría (`categories`, "/Almacén/Desayuno y Merienda/"), primero las subcategorías (`jumbo`) y después el departamento, el primer tramo (`jumbo_section`). DAR y La Gallega no publican categorías en su listado.
- `data/promos/<cadena>.json` (Carrefour y Coto): descuentos por banco, tarjeta o billetera, un `BankPromo` por línea, ordenado por `id`. Campos: `chain`, `id`, `discount_pct`, `title`, `payment`, `conditions`, `days` (1 = lunes ... 7 = domingo; vacío si la cadena no lo dice), `online`, `in_store`, `formats`, `valid_until` (aaaa-mm-dd), `legal`, `url`. Se leen en el scrape de cada cadena, con el mismo cliente, después de las ofertas. Si fallan (o traen 0 después de un día con promos) queda el archivo anterior y la cadena no se marca como caída. Los nombres de bancos y logos salen de `[promo_names]` en `config/stores.toml`.
- `data/run.json`: resumen de la última corrida por cadena (`ok`, `offers`, `seconds`, `error`). Si una cadena falla (error o 0 ofertas), su archivo de ofertas del día anterior queda como está en `data/`, pero el sitio la publica vacía con un aviso (ver abajo).
- El detector descarta `list_price` menores o iguales al precio, o más de 5 veces mayores (el `ListPrice` de Jumbo, que no es un precio anterior), y calcula `discount_pct` truncado (nunca muestra más descuento que el real; 35,5% es 35, como el "35%Dto" de Coto).

## Sitio generado (`dist/`)

`cargo run --release -- build` lee `data/`, `config/stores.toml` y `config/site.toml`, y escribe:

| Ruta | Qué es |
| --- | --- |
| `/` | Portada: búsqueda con filtros y las mejores ofertas de cada cadena (`home_per_chain` de `config/site.toml`). Mientras hay una búsqueda o un filtro activo, `app.js` le pone `searching` a `.home-layout` y solo se ven los resultados. Los filtros van en la URL: `q` (texto), `cadena` (ids separados por coma), `categoria` (id de categoría), `min` (descuento mínimo), `promo` (`rebaja`, `nxm`, `2da`, `varias`, según el texto de la promo) y `orden` (`precio`, `nombre`; vacío = descuento). |
| `/<cadena>/`, `/<cadena>/pagina/N/` | Todas las ofertas de la cadena, de a 100, ordenadas por descuento. |
| `/categoria/<id>/`, `/categoria/<id>/pagina/N/` | Las ofertas de una categoría (ids de `[[categories]]` en `config/stores.toml`) de todas las cadenas, de a 100, ordenadas por descuento (`categoria.html`). Solo las categorías con ofertas ese día. Son para buscadores: los atajos "Por categoría" de la portada enlazan acá, pero `app.js` filtra en el lugar con el `data-quick` del link; el botón "Buscar y filtrar en ..." lleva a `/?categoria=<id>`. |
| `/guardados/` | Tus guardados (tarjetas o lista de compras) y el botón de avisos. Se llega con el marcador del header, que muestra cuántos hay. Todo sale de `localStorage`, así que va con `noindex`, sin canonical y fuera del sitemap, pero está en el precache del service worker (lista de compras sin señal). `/#guardados` (links y avisos viejos) redirige acá. |
| `/datos/` | Explicación de los datos abiertos y sus campos. |
| `/datos/<cadena>.json`, `/datos/hoy.csv` | Datos abiertos. |
| `/preguntas-frecuentes/`, `/terminos/`, `/privacidad/` | Páginas informativas y legales. Muestran `contact` de `config/site.toml` si no está vacío. |
| `/datos/buscar.json` | Índice compacto para la búsqueda: `[clave, cadena, nombre, precio, precio_anterior, descuento, promo, url, miniatura, categoria, historial, otra_cadena]`. `historial` es `[tipo, texto]` (ver "Historial de precios") o `null`; `otra_cadena`, ver "Mismo producto en otra cadena". |
| `/bancos/` | Descuentos por banco agrupados por día (una promo de varios días aparece en cada uno; las sin día van en "Sin día indicado"). `app.js` (`setupPromoDays`) marca el día de hoy en hora argentina y lo pone primero. Sin promos vigentes no hay página ni pestaña. El build saca las que tienen `valid_until` pasado. |
| `/datos/bancos.json` | Las mismas promos en JSON (array de `BankPromo`). |
| `/datos/actualizado.json` | `{"generated_at": "..."}` de la última corrida. El service worker no lo cachea: `app.js` lo compara con `body[data-updated]` de la página para avisar si las ofertas en pantalla no son de hoy. |
| `/sitemap.xml`, `/robots.txt`, `/llms.txt` | SEO y descubrimiento por IAs. |
| `/og-image.png` | Imagen de 1200x630 para los links compartidos (`og:image`, `summary_large_image`). Sale de `web/og-image.png`; si cambia el nombre o la paleta, rehacerla. |
| `/manifest.webmanifest`, `/sw.js`, `/app.js`, `/icons/` | PWA. |
| `/styles.css`, `/fonts/inter-latin-wght.woff2`, `/fonts/OFL.txt` | Estilos (paleta "Celeste Rosario" en variables CSS, modo oscuro con `prefers-color-scheme`) e Inter alojada en el sitio con su licencia. Precacheados para offline. Sin estilos inline: la CSP solo permite este archivo. Las tarjetas de `templates/offers.html` y las que arma `renderList` en `app.js` usan las mismas clases: si se cambia una, cambiar la otra. Lo mismo con la regla del chip de promo (`promo_chip` en `site.rs` y `promoChip` en `app.js`) y con los íconos (`templates/icons.html` e `ICONS` en `app.js`). |
| `/theme.js` | Aplica el modo claro/oscuro guardado (`localStorage`, clave `ofertas-rosario:tema`) en `data-theme` de `<html>` antes de pintar; se carga sin `defer`. El botón del header lo cambia (`setupTheme` en `app.js`). |
| `/_headers` | Headers de Cloudflare: `sw.js` sin caché, `datos/` con CORS abierto y `max-age=0, must-revalidate` (el HTML ya sale así por defecto). Para todo: CSP solo `'self'` (nada de terceros ni inline), `frame-ancestors 'none'`, Permissions-Policy, COOP y HSTS. Si se suma un recurso externo o un estilo inline, hay que tocar la CSP. |
| `/404.html` | Página de error (Workers la usa con `not_found_handling: "404-page"`). |

Si `run.json` marca una cadena con `ok: false`, el build la publica sin ofertas: su sección y la portada dicen "Hoy no pudimos leer las ofertas de ...", y queda fuera de `buscar.json` y `hoy.csv` (`datos/<cadena>.json` sale como `[]`). Plantilla del aviso: `templates/failed.html`.

Las plantillas (`templates/`) y los assets (`web/`) se embeben en el binario con `include_str!`/`include_bytes!`: hay que recompilar para ver cambios. La clave de cada oferta es `<cadena>:<id>`. Los guardados van en `localStorage` (`ofertas-rosario:guardados`) como `[{ "key": "<cadena>:<id>", "name": "..." }]`; versiones viejas guardaban solo las claves, y `app.js` las sigue leyendo.

### Historial de precios

`src/history.rs`. El build lee de git los commits de `data/offers/<cadena>.json` de los últimos 30 días (el bot commitea cada scrape) y arma qué decían los datos cada día; un día sin commit (los datos no cambiaron) toma el último anterior. Sin git o fuera de un repo, no hay comparaciones. Por eso `deploy.yml` hace checkout con `fetch-depth: 0`. Solo hay precio de los días en que el producto estuvo en oferta. Con 3 días previos o más, cada oferta puede tener una marca (`Signal`), en la tarjeta (`templates/offers.html` y `renderList` en `app.js`) y en `buscar.json`:

- `warn` "El precio anterior subió hace poco": el tachado de hoy supera en más de 15% al más bajo visto, y el precio no bajó (no es menor que el mínimo visto) ni subió (no supera la mediana). Si suben los dos, es inflación y no se marca.
- `good` "N% menos que en los últimos 30 días": solo para productos que nunca tuvieron precio anterior (DAR), al menos 5% por debajo de la mediana.
- `good` "El más bajo en 30 días": menor que todos los precios vistos.
- Nada si el precio cae más de 60% contra el mínimo visto: casi siempre es un cambio de unidad o envase.

### Mismo producto en otra cadena

`same_product` en `src/site.rs`: junta las ofertas del día por código de barras (sin ceros adelante; se descartan los de menos de 8 dígitos y los de 13 que empiezan con 2, que son códigos propios de cada súper, como los de verdulería pesada). Si el mismo código está en oferta en otra cadena, la tarjeta muestra "En Coto: $X" con link a esa oferta, "c/u llevando N" si es una promo por cantidad y "(más barato)" si allá cuesta menos; con varias ofertas del mismo código, se toma la más barata. DAR no publica EAN, y La Gallega solo en unas pocas ofertas (su código es el EAN en los envasados y uno propio en el resto). Jumbo queda afuera de los dos lados: sus precios son de Buenos Aires. En `buscar.json` es la columna 12: `[cadena, precio en centavos, url, unidades]` o `null`. El 21/11/2026 coincidían 554 productos.

## SEO y descubrimiento por IAs

- HTML generado de antemano, con las ofertas escritas en la página. Nada de SPA con `<div id="root">` vacío.
- Una sección por cadena, una por categoría y `/bancos/`. Cada página con `title`, `description`, canonical, Open Graph (imagen de 1200x630) y `lang="es-AR"`.
- JSON-LD de schema.org (`ItemList` de `Product` + `Offer`, precio en ARS) y `BreadcrumbList` (Inicio > cadena o categoría > Página N) en las páginas paginadas.
- `sitemap.xml`: las páginas con ofertas llevan como `lastmod` la fecha de la corrida (no la del build); las informativas, sin `lastmod`. `robots.txt` permite GPTBot, ClaudeBot, PerplexityBot y Google-Extended. Revisar que Cloudflare no tenga activado el bloqueo de bots de IA.
- `llms.txt` con el resumen del proyecto y links a cadenas, categorías y datos.
- Datos abiertos: `/datos/<cadena>.json` y `/datos/hoy.csv`.
- Google Search Console: verificación con la etiqueta HTML (`google_site_verification` en `config/site.toml`, vacío = sin etiqueta). Bing Webmaster (alimenta ChatGPT Search y Copilot) se importa desde Search Console.

## Reglas de cortesía con los sitios

- User-Agent identificable, en `config/stores.toml`. Desde el lanzamiento (13/11/2026) es `OfertasRosario/0.1 (+https://github.com/EzequielRindello/descuentos-rosario)`. Nunca hacerse pasar por un navegador.
- Respetar `robots.txt`. Excepción decidida por el mantenedor: La Gallega (ver Decisiones en `STATUS.md`, 05/12/2026).
- Una corrida por día, pausa entre requests, sin paralelismo agresivo.
- No extraer keys ni tokens de las páginas para usar sus APIs privadas.

## Fuentes verificadas (10 y 11/11/2026)

### Carrefour (VTEX Intelligent Search)

- Endpoint: `GET https://www.carrefour.com.ar/api/io/_v/api/intelligent-search/product_search/category-1/<slug>`
- Parámetros: `query=`, `count=50`, `page=N`, `sort=discount:desc`, `hideUnavailableItems=true`, `regionId=U1cjY2FycmVmb3VyYXIwMDE4` (base64 de `SW#carrefourar0018`, Rosario).
- La región cambia el precio: yerba Mañanita 1 kg a $4.589 con región y $5.749 sin región. En una muestra del 11/11/2026, 4 de 20 ofertas tenían otro precio sin región.
- El seller `carrefourar0018` es el **Hiper Rosario Fisherton** (Av. Circunvalación 1977 bis): punto de retiro `carrefourar0018_0018PR` en `/api/checkout/pub/pickup-points?postalCode=2000&countryCode=ARG`. También atiende el retiro en Hiper Rosario Sur.
- Ojo: el código postal de Rosario para envío a domicilio (`/api/checkout/pub/regions?country=ARG&postalCode=2000`) da **otra región**, con vendedores de otras ciudades (Hiper Merlo, Market Palomar...). Quien entra a la web con su CP puede ver otro precio; para ver el nuestro hay que elegir retiro en Hiper Rosario Fisherton. La web no toma `regionId` por URL (se guarda en una cookie), así que el link a la cadena no puede fijarla.
- Imágenes: `items[0].images[0].imageUrl`, en `carrefourar.vtexassets.com`. Coto: `product.mediumImage.url`, en `static.cotodigital3.com.ar`. DAR: `Fotos/Articulos/<codigo>.jpg` en su propio servidor. Jumbo: igual que Carrefour, en `jumboargentinaio.vtexassets.com`. La Gallega: `Fotos/Articulos/<codigo>.jpg` en su servidor. Se guardan en `image`. Las páginas muestran una miniatura de Carrefour y Jumbo (`/ids/<id>-160-160/`) y de Coto, DAR y La Gallega (la foto tal cual: la de DAR es de 280 px y pesa 3 a 12 KB), cargada desde la cadena con carga diferida. Si una foto da error, `app.js` la saca y la tarjeta queda sin foto. Los dominios están en la CSP de `web/_headers` y en `thumbnail()` de `src/site.rs`: si cambian, tocar los dos.
- Categorías de súper (de `/api/catalog_system/pub/category/tree/1`): `almacen`, `desayuno-y-merienda`, `bebidas`, `lacteos-y-productos-frescos`, `carnes-y-pescados`, `frutas-y-verduras`, `panaderia`, `congelados`, `limpieza`, `perfumeria-y-farmacia`, `mundo-bebe`, `mascotas`.
- Por producto: `productName`, `items[0].ean`, `items[0].sellers[0].commertialOffer.{Price, ListPrice, AvailableQuantity}`. Descuento = 1 − Price / ListPrice.
- Se pagina hasta que el descuento llega a 0. Sin `hideUnavailableItems` aparecen primero productos sin stock con precio 0.
- Límite: más allá de ~2.500 resultados por consulta la API no devuelve nada (página 60 de 50 vino vacía). Por eso se consulta por categoría.
- `Teasers` (promos tipo 2x1) vienen vacíos en esta API. Queda pendiente.
- No hace falta el hash de GraphQL que usa ratoneando (rota cada pocos meses).
- Primera corrida real (10/11/2026): 1.643 ofertas en 12 categorías, 172 s. Todas con EAN y precio de lista. Descuento mediano 14%, máximo 70%.

### Coto (Endeca, endpoint viejo)

- La API nueva (`api.coto.com.ar/.../products/offers/...`) exige una `key` de Constructor.io. Descartada.
- Endpoint: `GET https://www.coto.com.ar/sitios/cdigi/categoria/_/N-<tipoOferta>?Nrpp=50&No=<offset>&Nr=<filtro>&format=json`
- Filtro de tienda: `Nr=AND(product.sDisp_165:1004,product.language:español,OR(product.siteId:CotoDigital))`. Con 165 da menos resultados que con 200 (3.023 contra 4.071 en "Hasta 30% DTO"), o sea que filtra por disponibilidad en Alto Rosario.
- Tipos de oferta (`product.tipoOferta`): la dimensión es multi-selección, así que todos los tipos se combinan en una sola consulta `N-aZbZc...` (OR). El scraper los descubre en cada corrida: lee el menú de la dimensión en `/sitios/cdigi/categoria?Nr=<filtro>&format=json` y sigue su `moreLink` para ver todos. El 10/11/2026 había 22 tipos (2X1, 3X2, 6X5, 8X7, "Hasta 20/30/40/50% DTO!!", "2da Unid 50/70%", "Exclusivas", etc.).
- `Nrpp` acepta al menos 500 (3,6 MB en ~1 s). Se usa 200.
- Primera corrida real (10/11/2026): 13.400 ofertas disponibles en la 165, 99 s. Descuento mediano 30%, máximo 80%. Promos más comunes: "30%Dto", "25%Dto", "35%Dto", "1 Pago 20%".
- Categorías (dimensión `product.category`): Almacén, Bebidas, Frescos, Congelados, Limpieza, Perfumería, Electro, Textil, Hogar, Aire Libre. El scraper descarta los productos cuyo `allAncestors.displayName` incluye alguna de `exclude_categories` (hoy Electro, Textil, Hogar y Aire Libre). Con el filtro quedaron 4.766 ofertas (se descartaron 8.634).
- URL de producto: se arma como `https://www.coto.com.ar/sitios/cdigi/productos` + `detailsAction.recordState` (sin `?format=json`). Redirige a `/productos/...` del sitio nuevo y muestra el producto. Verificado el 11/11/2026: porotos Lonquimay a $1.201,80 con 70% off y precio regular $4.006, igual que en nuestros datos.
- Promos de 2da unidad: `precioDesc` es el precio por unidad llevando 2, y `textoLlevando` dice la condición ("Llevando 2"). El scraper arma `promo` como "70% 2da (Llevando 2)".
- Por producto (en `records[0].attributes`): `product.displayName`, `product.eanPrincipal`, `sku.dtoPrice` (JSON con `precioLista`), `product.dtoDescuentos` (JSON con `textoDescuento` y `precioDescuento`), `product.dtoDescuentosMediosPago`, `product.sDisp_<tienda>`.
- Precio normal = `precioLista`. Si no es mayor que el de oferta, se usa `textoPrecioRegular` de `product.dtoDescuentos` ("Precio Contado: $2499"), que es lo que la web muestra como "Precio regular". Pasa en "Otras Ofertas" (verdulería, pescadería, carnicería): ahí `precioLista` es igual al precio de oferta. Cuando están los dos, coinciden. Verificado el 11/11/2026 en la web (Naranja Jugo $899 con regular $2.499, Lechuga Capuchina, Merluza). Precio de oferta = `precioDescuento`. El campo `precio` de `sku.dtoPrice` NO es el precio del producto (parece precio por unidad de medida).
- El precio es de la lista 200 (online). Según el brief, la 165 coincidió con la 200 en 150 ofertas comparadas. Validar con SEPA más adelante.
- `sDisp`: 1004 parece "disponible" y 1001 "no disponible". A confirmar.

### DAR (ASP clásico)

- No tiene `robots.txt`.
- Sin los headers `Accept: text/html...` y `Accept-Language: es-AR`, el sitio rebota en loop entre `index.asp` y `Login.asp`. Con esos headers (y el User-Agent identificable) responde normal. No hace falta login.
- TLS viejo: solo ofrece `ECDHE-RSA-AES256-SHA384`. Con rustls la conexión se corta ("connection reset by peer"); con OpenSSL anda.
- Flujo con una misma sesión (cookie `ASPSESSIONID...`):
  1. `GET /index.asp` siguiendo la redirección a `Login.asp`, que sirve la home (~15 KB). **Hay que entrar por `index.asp`:** si se entra directo a `Login.asp` devuelve una página de 3 KB y la sesión queda inservible (`Productos.asp` rebota a login).
  2. `POST /carrito.asp` con `TM=CM&1n=undefined&2n=undefined&3n=undefined&4n=undefined&Crit=&Dat=` (abre la sección Ofertas).
  3. `GET /Productos.asp?Of=S` (página 1).
  4. `GET /productos.asp?page=N&N1=&N2=&N3=&N4=` (páginas siguientes).
- ~300 ofertas: 15 páginas de 20. El tamaño de página se cambia con el select `cantProd` (cookie, hasta 50).
- Por producto (`li.cuadProd`): nombre en `.desc`, precio en `.precio` (formato `$475,<b>00</b>`), código de 13 dígitos en `PCompra('0000000029345')` (código interno, no EAN). Foto en `Fotos/Articulos/<codigo>.jpg`.
- Solo trae precio final, sin precio anterior. El descuento real sale del historial propio.
- Primera corrida real (10/11/2026): 280 ofertas en 15 páginas, 17 s.
- Detalle por producto en `Detalle.asp?Pr=<codigo>&P=1` (sin revisar).
- Promos bancarias (revisado el 13/11/2026): el link "Promociones Bancarias" del pie hace `POST /Login.asp` con `TM=PT&Crit=`, y esa página carga `PromosTar.asp`. Son solo imágenes (`Fotos/Promos/<n>-<Banco>_<fecha>.jpg`: Naranja, Credicoop, Municipal, MODO y Patagonia el 13/11), sin día, % ni tope en texto. No se puede leer sin OCR.

### Jumbo (VTEX Intelligent Search + promos de la tienda, revisado el 11/12/2026)

- **No tiene precios de Rosario.** Jumbo no vende online en Rosario: `/api/checkout/pub/pickup-points` no devuelve nada cerca (ni para CABA: el endpoint no sirve en Jumbo) y `/api/checkout/pub/regions` da error para cualquier código postal. Cada sucursal es un canal de venta (`sc`) con su vendedor (`sc=32` Martínez, `sc=33` `jumboargentinad061`, `sc=34` Córdoba 700; del 35 en adelante, vacíos) y ninguno es Rosario. Se lee el catálogo por defecto (el de la web sin elegir sucursal) y el sitio avisa que son precios de Buenos Aires (`hint`, la marca "precio de Buenos Aires" en cada tarjeta y una pregunta frecuente). La sucursal física es Jumbo Portal Rosario.
- Catálogo: `GET https://www.jumbo.com.ar/api/io/_v/api/intelligent-search/product_search/category-1/<departamento>?query=&count=50&page=N&hideUnavailableItems=true`. Corta en ~2.500 resultados por consulta: un departamento más grande (Almacén, 3.902 el 11/12/2026) se lee por subcategoría (`.../category-1/almacen/category-2/<sub>`, slugs de `/api/catalog_system/pub/category/tree/2`). Súper completo: ~10.500 productos, ~210 páginas.
- `Price` es el precio normal. `ListPrice` no es un precio anterior (es unas 100 veces el precio). La promo no viene en el catálogo: `teasers`, `discountHighlights` y `Teasers` del catálogo viejo están vacíos, `clusterHighlights` no coincide con el sello, y la simulación de carrito (`/api/checkout/pub/orderForms/simulation?sc=32`) no la aplica.
- **Promos:** `POST https://www.jumbo.com.ar/_v/search-promotions` con `{"seller":"jumboargentinaj5202martinez","skus":["<itemId>", ...]}` (hasta 50 por pedido, lo probado; la web pide de a uno). Es lo que usa su web para el sello. Responde `{"promotions":{"jumbo_prime":{"promotions":{<sku>:{...}}},"generic":{...},"sgc":{...}}}`; por SKU: `categoryType` (`percentual`, `segundo_al`), `code` (el sello: "40%", "2do al 80%"), `effectiveDiscount` (descuento por unidad: "0.40" también para "2do al 80%"), `start`/`end`, `providers` (medio de pago) y `days`. Un cuerpo distinto da `400 {"error":"invalid_request"}`. Las de `jumbo_prime` se ven en la web sin login.
- Se guarda: `percentual` como precio rebajado (`price` = normal × (1 − descuento), `list_price` = normal); `segundo_al` como Coto (`price` = por unidad llevando 2, `promo` = "80% 2da (Llevando 2)" o "2x1 (Llevando 2)"). Se saltean: otro `categoryType`, con `providers` o `days`, fuera de fechas, o si `effectiveDiscount` no coincide con el sello. Si un SKU está en dos grupos, gana el descuento más grande.
- El 11/12/2026, en 750 SKUs de muestra: 30 con promo (20 `segundo_al` y 8 `percentual` en `jumbo_prime`, 2 `percentual` en `generic`).
- Historia: hasta el 11/12/2026 se leían colecciones de segunda unidad (`66925`, `66926`, `66928`, "Jumbo al 100/70/50"). Con el cambio de campaña quedaron vacías y las nuevas no decían la promo real (el Lomo de Atún La Campagnola estaba en "Jumbo al 70" y la web mostraba "2do al 80%").
- Departamentos de súper (de `/api/catalog_system/pub/category/tree/1`): `almacen`, `bebidas`, `frutas-y-verduras`, `carnes`, `pescados-y-mariscos`, `quesos-y-fiambres`, `lacteos`, `congelados`, `panaderia-y-pasteleria`, `rotiseria`, `perfumeria`, `limpieza`, `mascotas`, `mundo-bebe`.
- Por producto: `productId`, `productName`, `linkText` (URL `https://www.jumbo.com.ar/<linkText>/p`), `categories`, `items[0].itemId` (el SKU de las promos), `items[0].ean`, `items[0].images[0].imageUrl`, `items[0].sellers[0].commertialOffer.{Price, AvailableQuantity}`.
- `robots.txt` no bloquea `/api/` ni `/_v/`.

### La Gallega (ASP clásico, revisado el 05/12/2026)

- Misma plataforma que DAR (Interdatos): `index.asp` redirige a `login.asp` (la home) y abre la sesión (`ASPSESSIONID...`). TLS moderno: anda con rustls, no necesita OpenSSL.
- Su `robots.txt` dice `Disallow: /*?`, que abarca todas las páginas de ofertas. Se lee igual por decisión del mantenedor (ver Decisiones en `STATUS.md`), con las mismas reglas que el resto: una vez por día, pausa de 1 s y User-Agent con la URL del repo.
- Ofertas: `GET /productosnl.asp?TM=CM` (lo que hace el menú "Ofertas", `EnvioForm('CM')` en `scripts/Functions.js`), y las páginas siguientes `GET /productosnl.asp?pg=N&nl=&TM=CM`. 20 por página (el combo `cantProd` guarda otra cantidad en la cookie `cantP`, hasta 50). "1 de 119" dice cuántas páginas hay.
- Por producto (`li.cuadProd`): nombre en `.desc`; precio en `.precio`: o un solo precio (`.izq`), o el normal tachado (`.izqdes`) y el de oferta (`.der`). El 05/12/2026, 2.316 de 2.325 ofertas tenían precio anterior. Código en `PCompra('<codigo>')`: EAN de 13 dígitos en algunos envasados y un código propio en el resto. Foto en `Fotos/Articulos/<codigo>.jpg`, detalle en `productosdet.asp?Pr=<codigo>&P=1` (sirve de link).
- No hay categorías en el listado de ofertas.
- Primera corrida (05/12/2026): 2.324 ofertas en 119 páginas, ~2 min. Precio revisado contra la web (desodorante Rexona: $4.649, antes $5.467).

### Promos por banco y medio de pago (revisado el 13/11/2026)

Implementado en v0.1.1 (`src/scrapers/promos.rs`, fixtures en `tests/fixtures/*_promos.json`). Revisado de nuevo el 21/11/2026: Carrefour 31 vigentes (quedan 23), Coto 37 digitales y 49 de sucursal (quedan 30 tras unir repetidas). Filtros: solo las que tienen %; en Carrefour, si el texto lista provincias ("provincia(s) de", "válido para tiendas de") tiene que nombrar Santa Fe o Rosario (la dirección de la empresa en CABA no cuenta); en Coto, afuera las de CABA ("porteña", "CABA", "Ciudad Autónoma"). Riesgo conocido: un legal que nombre al "Banco de la Provincia de Buenos Aires" en una promo nacional queda afuera. Coto: la misma promo online y en sucursal se une en una; el prefijo "Exclusivo en sucursales." se saca del título; los días vienen con `id` 1 = domingo ... 7 = sábado. Carrefour: `active_to` es la medianoche UTC en que termina, así que el último día es el anterior en hora argentina. Por producto no vienen: `product.dtoDescuentosMediosPago` de Coto solo trae cuotas sin interés (40 de 600 productos, "pagando con todas las tarjetas").

**Carrefour**: la página `/descuentos-bancarios` arma la lista en el navegador con la app `valtech.carrefourar-bank-promotions`, que lee la entidad de Master Data `BP` por el GraphQL público del sitio:

- `POST https://www.carrefour.com.ar/_v/segment/graphql/v1?workspace=master` con el texto de la query (no hace falta el hash persistido ni ninguna key): `documents(acronym: "BP", schema: "mdv1", fields: [...], where: "active=true AND ((active_from < <ahora UTC>) AND (active_to > <ahora UTC>))", sort: "order ASC", pageSize: 999) { fields { key value } }`.
- Campos útiles: `title`, `sub_title` (tope y si acumula), `discount_percentage` (null en las de cuotas), `monday`...`sunday` (`"true"`/`"false"`), formato de tienda (`hyper`, `market`, `express`, `maxi`, `ecommerce`), `legal` (texto completo), `active_from`/`active_to`, `idBank` e `idCard` (nombres en las entidades `FB` y `FC`, misma query con `fields: ["id","image","name"]`).
- El 13/11/2026: 30 vigentes, 26 con %. Ojo: son nacionales y algunas son de otras provincias. La región solo está en el texto de `legal` (por ejemplo "AMBA, Mendoza, Córdoba..." o "provincias de: SANTA FE"), no en un campo.
- `robots.txt` no bloquea `/_v/`.

**Coto**: la página `/descuentos` usa un endpoint público, sin login:

- `GET https://www.coto.com.ar/rest/model/atg/actors/cProfileActor/getPromocionesMulticanal?enviroment=ag` (sic). Devuelve `result.promocionesDigitales` (web) y `result.promocionesSucursalesFisicas` (sucursal).
- Por promo: `textoDescuento` ("25% DE DESCUENTO" o "3 CUOTAS SIN INTERÉS"), `dias` (lista con `id` y `descripcion`) y `diasVigencia` ("Viernes", "Sabado y Domingo"), `descripcion` (medio de pago), `observacion` (tope, exclusiones, si aplica sobre productos en oferta), `icono` (logo: `logo_mercadopago.png`, `logo_naranjax2.png`...; es lo único que dice el banco, porque `banco` es un número y vale 0 en billeteras y programas). `vigenciaDesde`/`vigenciaHasta` vienen vacíos.
- El 13/11/2026: 37 digitales (14 con %) y 48 de sucursal (23 con %). El resto son cuotas sin interés en electro. Ejemplo: viernes 25% con todos los medios de pago dentro de la app de Mercado Pago, solo en sucursal. Algunas son solo de CABA ("Ciudadanía porteña", Banco Ciudad), y tampoco hay campo de región.

### Descartadas

- **Coto API nueva**: requiere key.
- **Todo Chen**: sin web.

## Referencias

- [ratoneando.ar](https://ratoneando.ar) y [ratoneando-go](https://github.com/matiasbontempo/ratoneando-go): comparador en vivo (Go + Redis), precios nacionales. De ahí sale el endpoint Endeca de Coto. Su web es una SPA sin contenido en el HTML: lo que no hay que hacer para SEO.

## Pendientes

La lista de tareas vive en `STATUS.md`.
