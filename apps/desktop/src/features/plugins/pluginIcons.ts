// Real brand icons for built-in plugins, bundled so they render offline.
const icons = import.meta.glob<string>("../../assets/plugin-icons/*.{png,svg}", {
  eager: true,
  query: "?url",
  import: "default",
});

const BY_KEY = new Map<string, string>(
  Object.entries(icons).map(([path, url]) => [
    path.slice(path.lastIndexOf("/") + 1).replace(/\.(png|svg)$/, ""),
    url,
  ]),
);

/** Bundled icon URL for a built-in plugin key, if one exists. */
export function builtinPluginIcon(pluginKey: string): string | null {
  return BY_KEY.get(pluginKey) ?? null;
}
