# Pinza

Cuelga en una cuerda, arriba de la pantalla, cada captura y todo lo que copias (Windows 10/11). Escrita en Rust: un solo `Pinza.exe`, sin instalar.

Inspirada en Tendedero para macOS (código MIT de Alejandro Buján). El nombre y el icono de Tendedero no se usan: el icono de Pinza está dibujado en código (`src/art.rs`).

## Características

- Historial visual de **capturas de pantalla y portapapeles** (texto e imágenes) en una cuerda con pinzas.
- **Búsqueda** también dentro de las capturas, con el OCR de Windows (sin conexión).
- Arrastrar una tarjeta a una carpeta u otra aplicación suelta una copia.
- Fijar tarjetas, guardarlas en el Escritorio, mostrarlas en su carpeta y deshacer lo último que quitaste.
- Icono en la bandeja: activar o desactivar cada fuente, vaciar, iniciar con Windows y salir.
- Órdenes por línea de comandos para automatizarla (se envían a la instancia que ya está abierta).

## Tecnología

Rust (edición 2021) · API nativa de Windows con la crate `windows` (ventana en capas, bandeja, atajos, portapapeles, arrastrar con OLE, OCR de WinRT) · [tiny-skia](https://crates.io/crates/tiny-skia) + ab_glyph para el dibujo · image · serde.

## Compilar

Necesitas [Rust](https://rustup.rs) estable. En Windows:

```
cargo build --release
```

El ejecutable queda en `target/release/pinza.exe` (puedes renombrarlo a `Pinza.exe`). El `build.rs` usa `zig rc` para incrustar icono, manifiesto y versión; instala [Zig](https://ziglang.org) o quita esas líneas.

Desde Linux:

```
rustup target add x86_64-pc-windows-gnu
cargo install cargo-zigbuild   # y Zig 0.13+ en el PATH
cargo zigbuild --release --target x86_64-pc-windows-gnu
```

Resultado: `target/x86_64-pc-windows-gnu/release/pinza.exe`. Sin firmar.

En Linux, `cargo run --release -- demo.png [hover|search|empty]` dibuja una tira de ejemplo.

## Uso

- Lleva el ratón al centro del borde superior de la pantalla, o pulsa **Ctrl+Alt+T**.
- **Clic**: copiar. **Doble clic**: abrir. **Clic derecho**: Copiar, Abrir, Fijar, Guardar en el Escritorio, Abrir en Recortes, Mostrar en la carpeta, Quitar. La **×** de la esquina también quita.
- **Arrastrar** una tarjeta a una carpeta u otra app suelta una copia.
- **Ctrl+Z** con el ratón sobre la cuerda devuelve lo último que quitaste.
- **Ctrl+Alt+F** busca, también el texto de las capturas. Intro copia, Esc cierra.

Los datos se guardan en la carpeta `Pinza datos` junto al `.exe` (o en `%APPDATA%\Pinza` si no se puede escribir ahí).

Órdenes para automatizar:

```
--mostrar --ocultar --alternar --buscar <texto> --fin-busqueda --estado <archivo.json> --captura <archivo.png>
--copiar <n> --abrir <n> --fijar <n> --quitar <n> --escritorio <n> --deshacer --colgar <imagen> --salir
```

## Estructura

- `src/win.rs`: ventana en capas, bandeja, atajos, portapapeles, carpeta de capturas, arrastrar (OLE), OCR.
- `src/render.rs`: dibujo de la cuerda, las pinzas y las tarjetas.
- `src/model.rs`: elementos, búsqueda, ajustes y persistencia.
- `src/art.rs`: la pinza y el icono.

## Autor

**Moncho Varela** · [github.com/nakome](https://github.com/nakome)

## Licencia

[MIT](LICENSE). Incluye las fuentes DejaVu Sans (licencia libre de Bitstream Vera / DejaVu).