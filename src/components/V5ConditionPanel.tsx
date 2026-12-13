type Props = {
  voiceCaption: string;
  styleCaption: string;
  showVoice: boolean;
  collapsed?: boolean;
  onToggle?: () => void;
  onChange: (patch: { voiceCaption?: string; styleCaption?: string }) => void;
  onApplyAll?: () => void;
  onApplySameSpeaker?: () => void;
  disabled?: boolean;
};

export function V5ConditionPanel({
  voiceCaption,
  styleCaption,
  showVoice,
  collapsed,
  onToggle,
  onChange,
  onApplyAll,
  onApplySameSpeaker,
  disabled,
}: Props) {
  return (
    <section className={`panel caption-panel${collapsed ? " collapsed" : ""}`}>
      <header className="panel-header" onClick={onToggle}>
        <h3>Voice & Style</h3>
        {onToggle && <span className="chevron">{collapsed ? "▸" : "▾"}</span>}
      </header>
      {!collapsed && (
        <div className="panel-body">
          {showVoice ? (
            <label className="param-field">
              <span className="param-label">声色（Voice caption）</span>
              <textarea
                className="line-caption-input"
                value={voiceCaption}
                disabled={disabled}
                placeholder="例: 落ち着いた低めの声の男性"
                rows={2}
                onChange={(e) => onChange({ voiceCaption: e.target.value })}
              />
            </label>
          ) : null}
          <label className="param-field">
            <span className="param-label">演技（Style caption）</span>
            <textarea
              className="line-caption-input"
              value={styleCaption}
              disabled={disabled}
              placeholder="例: 穏やかに、ゆっくりと話す"
              rows={2}
              onChange={(e) => onChange({ styleCaption: e.target.value })}
            />
          </label>
          <div className="apply-actions">
            <button type="button" disabled={disabled} onClick={onApplyAll}>
              全行に一括適用
            </button>
            <button
              type="button"
              disabled={disabled}
              onClick={onApplySameSpeaker}
            >
              同一話者行に一括適用
            </button>
          </div>
          <p className="hint">
            声色だけでも生成できます。参照・学習済み話者を使うときは声色を空にしてください。本文のタグは Tags から挿入します。
          </p>
        </div>
      )}
    </section>
  );
}
