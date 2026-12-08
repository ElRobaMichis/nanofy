# Iconos de la interfaz

SVG exportados de Figma (archivo de la comunidad «Spotify Redesign»), uno por icono, en su
rejilla original de 41 × 41. `src/app/icons.rs` los incluye en el ejecutable con
`include_str!` y los rasteriza con resvg al tamaño exacto en píxeles de cada pantalla (nítidos
a cualquier escala), recortando el margen común del set; el color lo pone el tinte de la app.

- Lo que el set pinta en negro se trata como hueco (el visto dentro de `check_filled.svg`); el
  resto, gris o verde, como tinta.
- Los iconos de la app sin equivalente aquí se siguen dibujando con las primitivas de
  `icons.rs`, en el mismo estilo.
- Para cambiar uno: sustituye su SVG (mismo nombre) o cambia el emparejamiento en `svg_source`.
