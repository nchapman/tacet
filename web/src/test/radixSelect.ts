import { act } from "react";

/**
 * jsdom helpers for driving Radix Select components in tests. Radix relies on
 * pointer capture (which jsdom does not implement) and on pointer events whose
 * `pointerType` jsdom's MouseEvent does not carry.
 */

/** Stub the pointer-capture APIs Radix Select calls on mount/interaction. */
export function stubPointerCapture(): void {
  (Element.prototype as any).hasPointerCapture = () => false;
  (Element.prototype as any).setPointerCapture = () => {};
  (Element.prototype as any).releasePointerCapture = () => {};
  (HTMLElement.prototype as any).scrollIntoView = () => {};
}

/** A bubbling pointer event with `pointerType: "mouse"`, as Radix expects.
 * Uses the native PointerEvent when available (jsdom ships one) so that
 * React's synthetic-event system picks up `pointerType` faithfully. */
function pointerEvent(type: string): Event {
  const PE = (globalThis as any).PointerEvent;
  if (typeof PE === "function") {
    return new PE(type, { bubbles: true, cancelable: true, button: 0, pointerType: "mouse" });
  }
  const event = new MouseEvent(type, { bubbles: true, cancelable: true, button: 0 });
  Object.defineProperty(event, "pointerType", { value: "mouse" });
  return event;
}

const flush = () => new Promise((r) => setTimeout(r, 0));

/**
 * Open a Radix Select by its trigger (located via an attribute selector such as
 * `[aria-label="Audio quality"]`) and return the rendered `[role="option"]`
 * elements. Options only exist while the menu is open.
 */
export async function openSelect(triggerSelector: string): Promise<HTMLElement[]> {
  const trigger = document.body.querySelector<HTMLElement>(triggerSelector)!;
  await act(async () => {
    trigger.dispatchEvent(pointerEvent("pointerdown"));
    await flush();
  });
  return Array.from(document.body.querySelectorAll<HTMLElement>('[role="option"]'));
}

/** Pick an option from an open Radix Select menu by its exact text. Radix does
 * not expose the item value in the DOM, so text is the only handle. Items
 * select on Enter/Space keydown, which works reliably in jsdom (pointer-event
 * selection depends on pointer-type tracking that jsdom does not faithfully
 * reproduce). */
export async function selectOptionByText(options: HTMLElement[], text: string): Promise<void> {
  const option = options.find((o) => o.textContent === text);
  if (!option) throw new Error(`no option with text "${text}"`);
  await act(async () => {
    option.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, key: "Enter" }));
    await flush();
  });
}