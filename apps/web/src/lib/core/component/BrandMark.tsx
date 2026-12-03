import { brand } from '@core/constant/brand';
import DefaultBrandMark from '@icon/brand-mark.svg';
import { type JSX, Show, splitProps } from 'solid-js';

type BrandMarkProps = JSX.SvgSVGAttributes<SVGSVGElement> & {
  class?: string;
  style?: JSX.CSSProperties | string;
};

/**
 * The product mark. Renders the organization's logo image when one is set
 * (`applyBrandOverride`), else the default monochrome mark in `currentColor`.
 * Drop-in for the `@icon/*.svg` components it replaces: takes `class`/`style`.
 */
export function BrandMark(props: BrandMarkProps) {
  const [local, rest] = splitProps(props, ['class', 'style']);
  return (
    <Show
      when={brand().hasCustomLogo}
      fallback={
        <DefaultBrandMark
          {...rest}
          class={local.class}
          style={local.style}
          aria-hidden="true"
        />
      }
    >
      <img
        src={brand().logoUrl}
        alt=""
        aria-hidden="true"
        class={local.class}
        style={typeof local.style === 'string' ? local.style : local.style}
        draggable={false}
      />
    </Show>
  );
}

/** The mark followed by the product name, for headers and welcome screens. */
export function BrandLogo(props: { class?: string; markClass?: string }) {
  return (
    <span
      class={`inline-flex items-center gap-2 font-semibold ${props.class ?? ''}`}
    >
      <BrandMark class={props.markClass ?? 'size-[1.2em]'} />
      <span>{brand().name}</span>
    </span>
  );
}
