// HeroUI publishes ES modules only, which the CommonJS test runner cannot load.
// Import this first in a node test that renders a component using HeroUI.
import Module from "node:module";
import { createElement, type ReactNode } from "react";

type Props = {
  children?: ReactNode;
  "aria-label"?: string;
  "aria-description"?: string;
  "aria-expanded"?: boolean;
  "aria-controls"?: string;
  tabIndex?: number;
  isDisabled?: boolean;
};

function part(tag: string): unknown {
  const render = ({ children, "aria-label": label, "aria-description": description, tabIndex, isDisabled, ...props }: Props) =>
    createElement(tag, {
      "aria-label": label,
      "aria-description": description,
      "aria-expanded": props["aria-expanded"],
      "aria-controls": props["aria-controls"],
      tabIndex,
      disabled: tag === "button" && isDisabled ? true : undefined,
    }, children);
  // Compound parts such as Modal.Header render their children the same way.
  return new Proxy(render, { get: (target, name) =>
    typeof name === "string" && /^[A-Z]/.test(name) ? part("div") : Reflect.get(target, name) });
}

const stub = {
  Alert: part("div"), AlertDialog: part("div"), Button: part("button"), Card: part("div"), Checkbox: part("div"), Chip: part("span"),
  Drawer: part("div"), Input: part("div"), ListBox: part("div"), Modal: part("div"), ProgressBar: part("div"), Select: part("div"), Tabs: part("div"),
  TextArea: part("div"), Tooltip: part("div"),
  toast: { success() {}, danger() {}, warning() {} },
};
const loader = Module as unknown as { _load(id: string, ...rest: unknown[]): unknown };
const load = loader._load;
loader._load = function (id, ...rest) {
  return id === "@heroui/react" ? stub : load.call(this, id, ...rest);
};
