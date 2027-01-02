# Avisos de terceros

English: [Third-party notices](../en/third-party-notices.md).

## Telegram

Bento usa la API de Telegram y no está afiliado a Telegram. Bento no es una app oficial de Telegram ni está respaldado por Telegram. Bento usa su propio identificador de aplicación de la API de Telegram y se rige por las [condiciones de la API de Telegram](https://core.telegram.org/api/terms).

Telegram es una marca de sus respectivos titulares. El nombre se usa solo para indicar con qué servicio funciona Bento.

Para usar la nube de Bento necesitas tu propia cuenta de Telegram, sujeta a las [condiciones de servicio](https://telegram.org/tos) y a la [política de privacidad](https://telegram.org/privacy) de Telegram.

## Otros servicios

- **Cloudflare** aloja el sitio web de Bento (Cloudflare Pages) y el relay de emparejamiento (Cloudflare Workers).
- **GitHub** publica las versiones de Bento y los metadatos que Bento consulta para buscar actualizaciones.

## Software de código abierto

Bento se construye con componentes de código abierto. Esta lista resume los principales; la lista completa de cada versión, con versiones exactas y licencias, está en el SBOM CycloneDX (`bento-*.cdx.json`) publicado junto a cada versión en GitHub. Los textos completos de las licencias acompañan a cada componente.

### Aplicación de escritorio

| Componente | Licencia |
|---|---|
| Electron | MIT |
| Chromium (incluido en Electron) | BSD-3-Clause y otras licencias de terceros listadas por Electron |
| Node.js (incluido en Electron) | MIT |

### Motor local (API y tareas en segundo plano, en la aplicación de escritorio, la CLI y la aplicación Android)

| Componente | Licencia |
|---|---|
| Biblioteca estándar de Rust | MIT OR Apache-2.0 |
| Tokio | MIT |
| axum, hyper, tower-http | MIT |
| serde, serde_json | MIT OR Apache-2.0 |
| clap | MIT OR Apache-2.0 |
| tracing | MIT |
| rusqlite | MIT |
| SQLite (compilado dentro de rusqlite) | Dominio público |
| grammers (cliente MTProto) | MIT OR Apache-2.0 |
| Crates de RustCrypto (aes-gcm, hkdf, hmac, sha1, sha2) | MIT OR Apache-2.0 |
| x25519-dalek | BSD-3-Clause |
| spake2 (RustCrypto) | MIT OR Apache-2.0 |
| qrcode | MIT OR Apache-2.0 |
| notify (vigilancia de archivos) | CC0-1.0 |
| reqwest | MIT OR Apache-2.0 |
| rustls | Apache-2.0 OR ISC OR MIT |
| tokio-tungstenite (WebSockets) | MIT |
| image | MIT OR Apache-2.0 |
| kamadak-exif | BSD-2-Clause |
| iana-time-zone (Windows) | MIT OR Apache-2.0 |
| jiff-tzdb (Windows; incluye la base de datos de zonas horarias de IANA, de dominio público) | Unlicense OR MIT |
| libheif-rs | MIT |
| libheif y libde265 (decodificación HEIF/HEIC en escritorio y CLI, enlazadas dinámicamente) | LGPL-3.0 |
| pdfium-render | MIT OR Apache-2.0 |
| PDFium (se carga al ejecutar si está presente) | BSD-3-Clause y licencias de terceros de PDFium |
| uniffi (enlaces de Android) | MPL-2.0 |
| JNA (enlaces de Android) | Apache-2.0 OR LGPL-2.1 |
| RapidOCR (adaptación de su proceso de OCR y sus conversiones ONNX de los modelos de PaddleOCR) | Apache-2.0 |
| Modelos de PaddleOCR (PP-OCRv6, clasificador PP-OCR mobile v2.0) | Apache-2.0 |
| YuNet (modelo de detección de caras) | MIT |
| SFace (modelo de reconocimiento de caras) | Apache-2.0 |
| RF-DETR nano de Roboflow (modelo de detección de gatos y perros, conversión ONNX cuantizada de onnx-community) | Apache-2.0 |
| DINO-v2-small for animal identification de AvitoTech, basado en DINOv2 de Meta (convertido a ONNX y cuantizado por Bento) | Apache-2.0 |
| `ort` (enlaces de ONNX Runtime para Rust) | MIT OR Apache-2.0 |
| ONNX Runtime | MIT |

### Aplicación Android

| Componente | Licencia |
|---|---|
| AndroidX, Jetpack Compose | Apache-2.0 |
| ZXing (lectura de códigos QR) | Apache-2.0 |
| ML Kit (reconocimiento de texto y escáner de documentos, mediante los servicios de Google Play si están) | Términos del servicio de ML Kit |

### Interfaz

| Componente | Licencia |
|---|---|
| React, React DOM | MIT |
| Radix UI | MIT |
| Tailwind CSS | MIT |
| Lucide (íconos) | ISC |
| Geist y Geist Mono (tipografías) | SIL Open Font License 1.1 |

El sitio web incluye las tipografías Geist y Geist Mono (SIL Open Font License 1.1, con sus licencias en `apps/site/src/assets/fonts/`) y trazados de íconos de Lucide (ISC).

### Búsqueda inteligente

La búsqueda inteligente (búsqueda por significado) está apagada hasta que la activas. El modelo no viene en los instaladores: Bento lo descarga solo cuando activas la función, desde el repositorio de Hugging Face de quien lo publica, fijado a un commit. El archivo debe coincidir con un SHA-256 fijado en la app. Bento muestra la licencia del modelo en Ajustes › Búsqueda inteligente antes de la descarga («Ver licencia») y guarda una copia junto al archivo descargado.

| Componente | Qué es | Licencia |
|---|---|---|
| **EmbeddingGemma 2** (Google), archivo `embeddinggemma-2-Q8_0.gguf` convertido por ggml-org | Modelo de embeddings, descargado solo cuando activas la búsqueda inteligente | Apache-2.0 |
| `llama-server` de llama.cpp (ggml-org), etiqueta `b12777` | Servidor local de embeddings, compilado por Bento desde el código fuente e incluido en los instaladores | MIT |
| Bibliotecas llama.cpp y ggml (ggml-org), etiqueta `b12777` | Android: convierte el texto de la búsqueda en el teléfono; compiladas por Bento desde el código fuente y enlazadas en la app | MIT |
| sqlite-vec (Alex Garcia) | Extensión de SQLite para el índice de vectores | Apache-2.0 OR MIT |

- **EmbeddingGemma 2**: fuente [`ggml-org/embeddinggemma-2-GGUF`](https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/tree/6ea3e3a309d12a4779cfda98b8c19800d2d5da71) en el commit `6ea3e3a309d12a4779cfda98b8c19800d2d5da71` (convertido de `google/embeddinggemma-2`), 309.855.456 bytes, SHA-256 `2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135`. La ficha del modelo pide que su uso respete la [Política de uso prohibido de Gemma](https://ai.google.dev/gemma/prohibited_use_policy). El modelo alternativo, [Qwen3-Embedding-0.6B](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B-GGUF/tree/370f27d7550e0def9b39c1f16d3fbaa13aa67728) (Qwen, Apache-2.0, SHA-256 `06507c7b42688469c4e7298b0a1e16deff06caf291cf0a5b278c308249c3e439`), se descarga de la misma forma solo si lo eliges.
- **llama.cpp**: compilado desde el [código de `b12777`](https://github.com/ggml-org/llama.cpp/tree/b12777) con los componentes que incorpora: cpp-httplib (MIT), nlohmann/json (MIT), xxHash (BSD-2-Clause), rotate-bits (MIT), sha1 y sha256 (dominio público), miniaudio (dominio público o MIT-0), stb_image (dominio público o MIT) y subprocess.h (Unlicense). Sus textos de licencia van en la carpeta `llama-server/licenses/` de la app.
- **llama.cpp en Android**: solo las bibliotecas `llama` y `ggml`, compiladas desde el mismo código sin sus herramientas, servidor ni código de red, van enlazadas en el motor de la app. El texto MIT va en la app (Ajustes › Acerca de › Licencias de código abierto).
- **sqlite-vec**: incluido en la app de escritorio y en la CLI.

ffmpeg no se incluye con Bento: si está instalado en tu sistema, Bento lo usa para generar miniaturas de vídeo y se rige por la licencia de esa instalación.
