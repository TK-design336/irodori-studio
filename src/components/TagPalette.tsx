import {
  V5_FREEFORM_TAG_SUGGESTIONS,
  V5_SCOPED_TAGS,
  type V5ScopedTagName,
} from "../lib/v5Tags";

type Props = {
  open: boolean;
  onInsertScoped: (tag: V5ScopedTagName) => void;
  onInsertFreeform: (body: string) => void;
};

export function TagPalette({ open, onInsertScoped, onInsertFreeform }: Props) {
  if (!open) return null;
  return (
    <div className="emoji-palette tag-palette" role="group" aria-label="タグ挿入">
      <div className="tag-palette-section">
        <span className="hint">範囲タグ</span>
        <div className="tag-palette-row">
          {V5_SCOPED_TAGS.map((t) => (
            <button
              key={t.name}
              type="button"
              className="tag-chip"
              title={`<${t.name}>…</${t.name}>`}
              onClick={() => onInsertScoped(t.name)}
            >
              {t.label}
            </button>
          ))}
        </div>
      </div>
      <div className="tag-palette-section">
        <span className="hint">自由記述 […]</span>
        <div className="tag-palette-row">
          {V5_FREEFORM_TAG_SUGGESTIONS.map((body) => (
            <button
              key={body}
              type="button"
              className="tag-chip"
              title={`[${body}]`}
              onClick={() => onInsertFreeform(body)}
            >
              [{body}]
            </button>
          ))}
          <button
            type="button"
            className="tag-chip"
            title="空の自由記述タグ"
            onClick={() => onInsertFreeform("")}
          >
            […]
          </button>
        </div>
      </div>
    </div>
  );
}
