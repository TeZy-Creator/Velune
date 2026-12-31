# Velune

**Modelado y animación 3D donde personas y agentes de IA trabajan en el mismo proyecto, con las mismas herramientas y al mismo tiempo.**

[Read in English](README.md) · [Descargar para Windows](https://github.com/TeZy-Creator/Velune/releases) · [Cómo funciona](docs/ARCHITECTURE.md)

![Una cámara de fotos modelada y dibujada en Velune](docs/camera.jpg)

> **Beta temprana (0.8.0).** Hasta la 0.3.0 se llamaba FORMA; los proyectos `.forma` se siguen abriendo. Funciona y está probada, pero puede tener
> fallos, y el formato de los proyectos puede cambiar entre versiones. Solo se ha compilado y probado en Windows. El instalador no está firmado, así
> que Windows puede mostrar un aviso.

## Lo que hace

Un agente de IA hizo todo esto con los comandos de Velune. Las imágenes salen tal cual del programa, sin retoques ni trazado de rayos, y los proyectos
están en [`examples`](examples) para abrirlos, desarmarlos y cambiarlos.

![Una caja de engranajes planetaria en marcha](docs/gears.webp)

*Caja planetaria con dientes de involuta (18, 15 y 48), rodamientos y 36 agujeros taladrados, girando con las proporciones correctas. [Video](docs/gears.mp4)*

| | |
|---|---|
| ![Sala](docs/room.jpg) | ![Café](docs/cafe.jpg) |
| *Sala, unos 160 objetos* | *Café* |
| ![La cámara desde arriba](docs/camera2.jpg) | ![El café de noche](docs/cafe-night.jpg) |
| *Cuero, perillas estriadas y números grabados* | *El mismo café con otra luz* |

![Una fogata de noche: llamas, chispas y humo iluminan una carpa, un perro y una persona](docs/campfire.webp)

*El fuego ilumina lo que tiene cerca y el viento se lleva el humo. [Video](docs/campfire.mp4)*

![Un grifo echa agua sobre una sábana que se hunde y gotea en una pila, y una bola rompe una maceta](docs/courtyard.webp)

*El grifo, la sábana mojada, la pila y la maceta se arreglan entre ellos. [Video](docs/courtyard.mp4)*

![Un pueblo con casas, árboles, un auto, personas y animales](docs/village.jpg)

*Hecho solo con piezas de la biblioteca; todas se pueden cambiar*

![Miel cayendo sobre unos panqueques, y después frutos](docs/breakfast.webp)

*La miel, la mantequilla y los frutos caen solos; el mantel hizo sus pliegues igual. [Video](docs/breakfast.mp4)*

![Una ola en un tanque de vidrio levanta una pelota y un bloque de madera](docs/tank.jpg)

*El agua dobla lo que hay detrás, toma color con la profundidad y lleva lo que es liviano*

![Fuego, explosión, fuegos artificiales, lluvia, nieve, humo, chispas, vapor y confeti](docs/effects.jpg)

*Diez efectos, cada uno un solo objeto*

![Cuatro momentos de una escena animada: huesos, texto, luz y cámara](docs/walker.jpg)

En una compu de 2015, calcular la geometría de la cámara toma 0.08 s, la de la sala 0.04 s y la de los engranajes 0.8 s.

- **Recetas, no mallas muertas.** Cada objeto es una lista de pasos que siempre se pueden cambiar.
- **Una biblioteca para empezar.** 61 piezas (muebles, árboles, casas, un auto, personas y animales con articulaciones, efectos) y 48 materiales. Haz clic, o
  arrástralas a su lugar: una taza a la mesa, un cuadro a la pared. Los agentes las añaden con un solo comando, `add_piece`.
- **Casi todo se anima.** Posición, luces, colores, cámara, desenfoque, textos y parámetros. Personajes con huesos sin pintar pesos,
  9 movimientos listos y una línea de tiempo que graba lo que haces.
- **Física sin complicarse.** Di qué es cada cosa, sólido, tela o líquido (del agua a la miel), y dale a reproducir. Todo lo visible ya es
  un obstáculo. Cualquier momento se puede quedar como modelo normal: deja caer un mantel y sigue trabajando con él.
- **Las cosas reaccionan.** Macetas y ventanas se rompen donde les pegan y derraman lo que llevan dentro. Los grifos echan agua. Una sábana atrapa el agua, se
  hunde, se oscurece, pesa más y gotea. Las explosiones lanzan y rompen lo que está cerca. Tarda uno o unos pocos segundos en una compu de 2015.
- **Fuego, humo, lluvia.** También vapor, chispas, explosiones, fuegos artificiales, nieve, polvo y confeti. Pon uno como cualquier objeto y cambia su tamaño,
  cantidad, ritmo y color. No hay nada que simular ni que esperar: arrancan al instante, siguen la línea de tiempo, dejan estela si se mueven, y la lluvia no entra en la casa.
- **Plastilina.** Jala una forma hacia ti, empújala, arrástrala, alísala o pellízcala. Los puntos aparecen donde trabajas, así que sirve cualquier forma.
- **Agentes de IA por MCP.** Nueve herramientas para Claude Code, Codex y otros. Tú decides si actúan libres, piden permiso o solo miran.
- **Pensada para compus modestas.** La calidad de la vista 3D baja sola si hace falta. En esa misma compu de 2015, un video de 3 segundos en 720p sale en más o menos un segundo.
- **Formatos abiertos.** Importa glTF, GLB, OBJ y STL. Exporta GLB (también animado), OBJ, STL y video MP4.

## Empezar

Descarga el instalador en [Releases](https://github.com/TeZy-Creator/Velune/releases). Un proyecto vacío te ofrece la biblioteca y ocho ejemplos; abre
«Engranajes» y pulsa `P`. Está en español e inglés: sigue el idioma de tu sistema, y se cambia en el menú del archivo.
Con `L` abres la biblioteca, con `A` la línea de tiempo y con `Ctrl K` haces cualquier otra cosa.

Velune funciona sin internet. Una vez al día la ventana le pregunta a GitHub cuál es la última versión y te avisa si hay una nueva; no envía nada sobre
ti ni tu proyecto.

Para conectar Claude Code: `claude mcp add velune -- "ruta\a\velune.exe" mcp`

## Comparada con Blender y Sculta

Sirven para cosas distintas. [Blender](https://www.blender.org) es un estudio completo para personas, con décadas de trabajo.
[Sculta](https://github.com/wrong-nebula/sculta) es un modelador pequeño y sin ventana para agentes. Velune está en medio: una ventana para ti y
herramientas para el agente, sobre un mismo proyecto.

### Velune y Sculta en la misma compu

Medido con la 0.4.1. Milisegundos que espera un agente, en una compu de 2015 (i5-6500) con Windows. Mismas piezas por MCP, cada vez con el programa recién abierto, mediana de 9.

| | Velune | Sculta |
|---|--:|--:|
| 30 agujeros uno por uno | **5** | 83 |
| 100 agujeros en una placa | **10** | 81 |
| Rehacer la malla de una bola | **15** | 553 |
| Bola menos bola, 4 600 caras cada una | **7** | 28 |
| Exportar 209 piezas a GLB | **17** | 146 |
| 200 piezas biseladas | **17** | 34 |
| Primera imagen, 4 vistas | **3.8** | 5.1 |
| Cambiar una de 200 piezas | 0.9 | 0.8 |
| De cero a un archivo GLB | 16.7 | **14.9** |
| Arranque | 12.9 | **9.1** |

Sculta revisa si las piezas se cruzan después de cada cambio, y eso le cuesta tiempo; en Velune es un paso aparte (`validate`).

### Velune y Blender, con datos publicados

Aquí **no** ejecuté Blender. Son tiempos que publicaron otras personas, **en otras compus, casi todas mucho más rápidas**. Tómalos como una idea del tamaño, no
como una carrera.

| | Velune, i5-6500 de 2015 | Blender |
|---|--:|---|
| Arrancar, hacer una pieza y escribir un GLB | **19 ms** | 947 ms y 1 307 ms (5.3; [1][v], [2][s], medidos por los autores de Sculta) |
| Solo arrancar, sin ventana | **13 ms** | 590–830 ms (5.2, Ryzen 7 9800X3D; [3][t]), 1 590 ms (5.2, Ryzen 7 7840HS; [4][e]) |
| Imagen de 4 vistas, 1024 px, ya abierto | **7 ms** borrador, 40 ms completa | 76–95 ms (5.2, RTX 5070; [3][t]) |
| Bola menos bola, 131 000 caras cada una | **45 ms** solo el corte, 97 ms con crear las dos bolas y responderle al agente | 112 ms motor Manifold, 584 ms motor Exact (no dice en qué compu; [5][b]) |

Velune le responde mucho antes a un agente porque es pequeña y arranca al instante. Sus cortes son rápidos porque solo tocan las caras
cercanas a la línea donde se cruzan dos sólidos; si hay caras apoyadas exactamente una sobre otra, el corte lo hace la librería Manifold, que con estas
bolas tardaba 584 ms. Y Blender hace muchísimo que Velune no hace: UV, simulaciones completas, composición, trazado de rayos.

[s]: https://github.com/wrong-nebula/sculta#readme
[v]: https://github.com/wrong-nebula/sculta/blob/main/docs/VERIFICATION_REPORT.md
[t]: https://github.com/B7Kompirine/blender-tether#measured-numbers
[e]: https://eight-engineering-blog.com/p998
[b]: https://projects.blender.org/blender/blender/pulls/148657

## Lo que falta

Sonido en los videos, telas que se rasguen, lluvia que moje, humo que rodee los objetos, pies que se peguen solos al suelo, edición de UV y STEP. Al importar un GLB se pierden sus texturas y animaciones.

Licencia: [MIT](LICENSE-MIT) o [Apache-2.0](LICENSE-APACHE), la que prefieras. Velune no tiene relación con la Blender Foundation ni con los autores de Sculta.

Cómo compilarla y más detalles: [README en inglés](README.md) y [arquitectura](docs/ARCHITECTURE.md).
