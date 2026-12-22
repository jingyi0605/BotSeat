import { Boxes } from "lucide-react";

const icons = import.meta.glob<string>("../../assets/provider-icons/*.svg", {
  eager: true,
  query: "?url",
  import: "default",
});

export function ProviderIcon({ icon }: { icon: string }) {
  const url = icons[`../../assets/provider-icons/${icon}.svg`];
  if (!url) return <Boxes aria-hidden />;
  if (icon.endsWith("-color")) return <img src={url} alt="" />;
  const mask = `url("${url}") center / contain no-repeat`;
  return <span aria-hidden style={{ mask, WebkitMask: mask, backgroundColor: "currentColor" }} />;
}
