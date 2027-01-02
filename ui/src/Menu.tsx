import { Icon, type IconName } from "./Icon";

interface Item {
  label: string;
  icon: IconName;
  onChoose: () => void;
}

/** A round button in the lower right corner, and the menu that it opens. The browser closes
 * the menu on Escape, or on a click elsewhere. */
export function Menu({ items }: { items: Item[] }) {
  return (
    <>
      <button
        className="plain corner right"
        aria-label="Menu"
        title="Menu"
        popoverTarget="menu"
      >
        <Icon name="menu" />
      </button>
      <nav id="menu" popover="auto" aria-label="Menu">
        {items.map(({ label, icon, onChoose }) => (
          <button
            key={label}
            className="plain"
            popoverTarget="menu"
            popoverTargetAction="hide"
            onClick={onChoose}
          >
            <Icon name={icon} />
            {label}
          </button>
        ))}
      </nav>
    </>
  );
}
