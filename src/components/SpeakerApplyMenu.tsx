import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

type Props = {
  /** 1-based line number (odd → 奇数行適用, even → 偶数行適用) */
  lineNumber: number;
  disabled?: boolean;
  /** この行で直前に選んでいた話者名。未変更なら null */
  formerSpeakerLabel: string | null;
  onApplyAll: () => void;
  onApplyParity: () => void;
  onApplyFromHere: () => void;
  onApplyFormerSpeaker: () => void;
};

type MenuPos = {
  top: number;
  left: number;
  openUp: boolean;
};

const MARGIN = 8;
const MENU_MIN_W = 232; // ~14.5rem
const EST_MENU_H = 168;

function computePos(trigger: DOMRect, menuW: number, menuH: number): MenuPos {
  const width = Math.max(MENU_MIN_W, menuW || MENU_MIN_W);
  // Prefer aligning the menu's right edge with the trigger's right edge
  // (same visual as CSS `right: 0`), then clamp into the viewport.
  let left = trigger.right - width;
  if (left < MARGIN) left = MARGIN;
  if (left + width > window.innerWidth - MARGIN) {
    left = Math.max(MARGIN, window.innerWidth - MARGIN - width);
  }

  const spaceBelow = window.innerHeight - trigger.bottom - MARGIN;
  const spaceAbove = trigger.top - MARGIN;
  const openUp = spaceBelow < menuH && spaceAbove > spaceBelow;

  if (openUp) {
    return { top: trigger.top - MARGIN, left, openUp: true };
  }
  return { top: trigger.bottom + 4, left, openUp: false };
}

export function SpeakerApplyMenu({
  lineNumber,
  disabled,
  formerSpeakerLabel,
  onApplyAll,
  onApplyParity,
  onApplyFromHere,
  onApplyFormerSpeaker,
}: Props) {
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState<MenuPos | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const btnRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const isOdd = lineNumber % 2 === 1;
  const parityLabel = isOdd ? "奇数行に適用" : "偶数行に適用";

  const updatePos = () => {
    const btn = btnRef.current;
    if (!btn) return;
    const rect = btn.getBoundingClientRect();
    const menu = menuRef.current;
    const menuW = menu?.offsetWidth ?? MENU_MIN_W;
    const menuH = menu?.offsetHeight ?? EST_MENU_H;
    setPos(computePos(rect, menuW, menuH));
  };

  useLayoutEffect(() => {
    if (!open) {
      setPos(null);
      return;
    }
    updatePos();
  }, [open, formerSpeakerLabel]);

  useEffect(() => {
    if (!open) return;
    const onDoc = (e: MouseEvent) => {
      const t = e.target as Node;
      if (rootRef.current?.contains(t)) return;
      if (menuRef.current?.contains(t)) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    const onReposition = () => updatePos();
    document.addEventListener("mousedown", onDoc);
    document.addEventListener("keydown", onKey);
    window.addEventListener("resize", onReposition);
    window.addEventListener("scroll", onReposition, true);
    return () => {
      document.removeEventListener("mousedown", onDoc);
      document.removeEventListener("keydown", onKey);
      window.removeEventListener("resize", onReposition);
      window.removeEventListener("scroll", onReposition, true);
    };
  }, [open]);

  const menu =
    open &&
    createPortal(
      <div
        ref={menuRef}
        className="speaker-apply-menu"
        role="menu"
        style={{
          top: pos?.openUp ? undefined : (pos?.top ?? 0),
          bottom: pos?.openUp
            ? window.innerHeight - (pos?.top ?? 0)
            : undefined,
          left: pos?.left ?? MARGIN,
          visibility: pos ? "visible" : "hidden",
        }}
      >
        <button
          type="button"
          role="menuitem"
          onClick={(e) => {
            e.stopPropagation();
            setOpen(false);
            onApplyAll();
          }}
        >
          全行に適用
        </button>
        <button
          type="button"
          role="menuitem"
          onClick={(e) => {
            e.stopPropagation();
            setOpen(false);
            onApplyParity();
          }}
        >
          {parityLabel}
        </button>
        <button
          type="button"
          role="menuitem"
          onClick={(e) => {
            e.stopPropagation();
            setOpen(false);
            onApplyFromHere();
          }}
        >
          以降の行に適用
        </button>
        <button
          type="button"
          role="menuitem"
          disabled={formerSpeakerLabel == null}
          title={
            formerSpeakerLabel == null
              ? "この行の話者を変更すると使えます"
              : `変更前の話者「${formerSpeakerLabel}」の行に、今の話者を適用`
          }
          onClick={(e) => {
            e.stopPropagation();
            if (formerSpeakerLabel == null) return;
            setOpen(false);
            onApplyFormerSpeaker();
          }}
        >
          {formerSpeakerLabel == null
            ? "変更前の話者と同一の行に適用"
            : `変更前「${formerSpeakerLabel}」と同一の行に適用`}
        </button>
      </div>,
      document.body,
    );

  return (
    <div className="speaker-apply" ref={rootRef}>
      <button
        ref={btnRef}
        type="button"
        className="line-btn speaker-apply-btn"
        disabled={disabled}
        aria-expanded={open}
        aria-label="話者の一括適用"
        title="話者の一括適用"
        onClick={(e) => {
          e.stopPropagation();
          setOpen((v) => !v);
        }}
      >
        ▾
      </button>
      {menu}
    </div>
  );
}
