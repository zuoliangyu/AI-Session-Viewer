/** One choice of a question the agent asked. */
export function QuestionOption({ label, description, multiSelect, selected, disabled, onSelect }: {
  label: string;
  description?: string;
  multiSelect: boolean;
  selected: boolean;
  disabled: boolean;
  onSelect: () => void;
}) {
  return (
    <button
      type="button"
      disabled={disabled}
      aria-pressed={selected}
      onClick={onSelect}
      className={`flex w-full items-start gap-2 rounded-md px-2.5 py-1.5 text-left text-xs ${
        selected ? "bg-primary/10 border border-primary/30" : "bg-muted/30"
      } ${disabled ? "cursor-default" : "hover:bg-accent transition-colors"}`}
    >
      <span aria-hidden="true" className={`shrink-0 mt-0.5 ${selected ? "text-primary" : "text-muted-foreground"}`}>
        {multiSelect ? (selected ? "☑" : "☐") : (selected ? "●" : "○")}
      </span>
      <div className="min-w-0 break-words">
        <span className={`font-medium ${selected ? "text-primary" : "text-foreground"}`}>{label}</span>
        {description && <p className="text-muted-foreground mt-0.5">{description}</p>}
      </div>
    </button>
  );
}
