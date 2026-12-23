import { useLayoutEffect, useRef, useState, type MouseEvent } from "react";
import { Menu, type MenuOptions } from "@tauri-apps/api/menu";
import { LogicalPosition } from "@tauri-apps/api/dpi";
import { isTauri } from "./api";

type Action = { text: string; run: () => void; disabled?: boolean; danger?: boolean };
type Items = (Action | false | null | undefined)[];
type Popup = { x: number; y: number; items: Items; origin: HTMLElement | null };

// Native menus can extend outside the mini player and lyric windows.
export async function nativeMenu(e: MouseEvent | globalThis.MouseEvent, items: MenuOptions["items"]) {
  e.preventDefault();
  e.stopPropagation();
  const at = new LogicalPosition(e.clientX, e.clientY);
  const menu = await Menu.new({ items });
  try { await menu.popup(at); }
  finally { await menu.close(); }
}

export function installEditMenu() {
  document.addEventListener("contextmenu", e => {
    if (e.defaultPrevented) return;
    e.preventDefault();
    if (!isTauri()) return;
    const field = (e.target as Element).closest<HTMLInputElement | HTMLTextAreaElement>("input:not([type=range],[type=checkbox],[type=color],[type=file]),textarea");
    if (!field || field.disabled) return;
    field.focus();
    const secret = field.type === "password";
    const items: NonNullable<MenuOptions["items"]> = [];
    if (!secret && !field.readOnly) items.push({ item: "Cut", text: "剪切" });
    if (!secret) items.push({ item: "Copy", text: "复制" });
    if (!field.readOnly) items.push({ item: "Paste", text: "粘贴" });
    items.push({ item: "SelectAll", text: "全选" });
    nativeMenu(e, items).catch(error => window.dispatchEvent(new CustomEvent("preference-error", { detail: String(error) })));
  });
}

export function useContextMenu() {
  const [popup, setPopup] = useState<Popup | null>(null);
  const ref = useRef<HTMLDivElement>(null);
  function open(e: MouseEvent, items: Items) {
    e.preventDefault();
    e.stopPropagation();
    const origin = document.activeElement as HTMLElement | null;
    const { left, bottom } = e.currentTarget.getBoundingClientRect();
    const keyboard = !e.clientX && !e.clientY;
    setPopup({ items, origin, x: keyboard ? left : e.clientX, y: keyboard ? bottom : e.clientY });
  }
  useLayoutEffect(() => {
    const menu = ref.current;
    if (!popup || !menu) return;
    menu.style.left = `${Math.max(6, Math.min(popup.x, innerWidth - menu.offsetWidth - 6))}px`;
    menu.style.top = `${Math.max(6, Math.min(popup.y, innerHeight - menu.offsetHeight - 6))}px`;
    const buttons = [...menu.querySelectorAll<HTMLButtonElement>("button:enabled")];
    buttons[0]?.focus({ preventScroll: true });
    const close = () => setPopup(null);
    const outside = (e: Event) => { if (!menu.contains(e.target as Node)) close(); };
    function keydown(e: KeyboardEvent) {
      e.stopPropagation();
      if (e.key === "Tab") return close();
      if (e.key === "Escape") { close(); popup?.origin?.focus({ preventScroll: true }); }
      const i = buttons.indexOf(document.activeElement as HTMLButtonElement);
      const next = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: -1 }[e.key];
      if (next === undefined) return;
      e.preventDefault();
      buttons[(next + buttons.length) % buttons.length]?.focus();
    }
    window.addEventListener("pointerdown", outside, true);
    window.addEventListener("scroll", outside, true);
    window.addEventListener("keydown", keydown, true);
    window.addEventListener("resize", close);
    window.addEventListener("blur", close);
    return () => {
      window.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("scroll", outside, true);
      window.removeEventListener("keydown", keydown, true);
      window.removeEventListener("resize", close);
      window.removeEventListener("blur", close);
    };
  }, [popup]);
  const menu = popup && <div ref={ref} role="menu" aria-label="快捷操作" className="context-menu" onContextMenu={e => e.preventDefault()}>
    {popup.items.map((item, i) => item === null ? <hr role="separator" key={i} /> : item &&
      <button role="menuitem" tabIndex={-1} className={item.danger ? "danger" : ""} key={i} disabled={item.disabled}
        onClick={() => { setPopup(null); item.run(); }}>{item.text}</button>)}
  </div>;
  return { open, menu };
}
