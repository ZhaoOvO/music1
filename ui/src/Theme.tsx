import { useLayoutEffect } from "react";
import { Check, Monitor } from "lucide-react";
import { usePreference } from "./preferences";

const themes = [
  ["amber", "琥珀黑"], ["pine", "松石绿"], ["dusk", "暮光紫"],
  ["porcelain", "晴空白"], ["rose", "樱花粉"], ["system", "跟随系统"],
];

function useTheme() {
  return usePreference("theme", 0, 0, themes.length - 1);
}

export function Theme() {
  const [index] = useTheme();
  useLayoutEffect(() => {
    const theme = themes[index][0];
    const light = matchMedia("(prefers-color-scheme: light)");
    const apply = () => {
      document.documentElement.dataset.theme = theme === "system" ? (light.matches ? "porcelain" : "amber") : theme;
    };
    apply();
    if (theme !== "system") return;
    light.addEventListener("change", apply);
    return () => light.removeEventListener("change", apply);
  }, [index]);
  return null;
}

export function ThemePicker() {
  const [index, choose] = useTheme();
  return <div className="themes" role="group" aria-label="界面主题">
    {themes.map(([id, name], i) => <button key={id} aria-pressed={i === index} onClick={() => choose(i)}>
      <span data-theme={id}>{id === "system" ? <Monitor size={16} /> : <i />}</span>
      {name}{index === i && <Check size={14} />}
    </button>)}
  </div>;
}
