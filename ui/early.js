// Waking the graphics card takes longer than loading everything else, so it begins before there is anything to draw.
navigator.gpu?.requestAdapter({ powerPreference: "high-performance" }).then((a) => a?.requestDevice()).then((d) => d?.destroy(), () => {});
