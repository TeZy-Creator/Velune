# Velune

Modelado y animación 3D donde personas y agentes de IA trabajan en el mismo proyecto, con las mismas herramientas y al mismo tiempo.

> **Beta temprana (0.4.0).** Hasta la 0.3.0 se llamaba FORMA; los proyectos `.forma` se siguen abriendo. Funciona y está probada, pero puede tener fallos, y el formato de los proyectos puede cambiar entre versiones.
> Solo se ha compilado y probado en Windows. El instalador no está firmado, así que Windows puede mostrar un aviso.

![Cuatro momentos de una escena animada: huesos, texto, luz y cámara](docs/walker.png)

## Qué hace

- **Recetas, no mallas muertas.** Cada objeto es una lista de pasos que siempre se pueden cambiar.
- **Casi todo se anima.** Posición, luces, colores, cámara, desenfoque, textos y parámetros. Personajes con huesos sin pintar pesos,
  9 movimientos listos y una línea de tiempo que graba lo que haces.
- **Agentes de IA por MCP.** Nueve herramientas para Claude Code, Codex y otros. Tú decides si actúan libres, piden permiso o solo miran.
- **Pensada para compus modestas.** La calidad de la vista 3D baja sola si hace falta.
- **Formatos abiertos.** Importa glTF, GLB, OBJ y STL. Exporta GLB (también animado), OBJ, STL y video MP4.

## Empezar

Descarga el instalador en [Releases](../../releases), abre `examples/walker.velune` y pulsa `P`.
Con `A` abres la línea de tiempo y con `Ctrl K` haces cualquier otra cosa.

Para conectar Claude Code: `claude mcp add velune -- "ruta\a\velune.exe" mcp`

## Lo que falta

Sonido en los videos, física, pies que se peguen solos al suelo, edición de UV y STEP. Al importar un GLB se pierden sus texturas y animaciones.

Licencia: [MIT](LICENSE-MIT) o [Apache-2.0](LICENSE-APACHE), la que prefieras.

Cómo compilarla y más detalles: [README en inglés](README.md) y [arquitectura](docs/ARCHITECTURE.md).
