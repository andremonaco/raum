import { splitProps, type ComponentProps } from "solid-js";

/** Already monochrome; `mono` is accepted so every harness icon shares one prop shape. */
export const ShellIcon = (props: ComponentProps<"svg"> & { mono?: boolean }) => {
  const [, rest] = splitProps(props, ["class", "mono"]);
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="2"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={props.class}
      aria-hidden="true"
      {...rest}
    >
      <polyline points="4 17 10 11 4 5" />
      <line x1="12" y1="19" x2="20" y2="19" />
    </svg>
  );
};
