import BrandMarkIcon from '@icon/brand-mark.svg';

interface LogoProgressProps {
  level: number;
  total: number;
  class?: string;
}

/** The brand mark filling left to right in the accent color as `level` rises. */
export function LogoProgress(props: LogoProgressProps) {
  const clipRight = () => `${100 - (props.level / props.total) * 100}%`;

  return (
    <span class={`relative block ${props.class ?? ''}`}>
      <BrandMarkIcon class="block size-full text-edge" />
      <BrandMarkIcon
        class="absolute inset-0 block size-full text-accent"
        style={{
          'clip-path': `inset(0 ${clipRight()} 0 0)`,
          transition: 'clip-path 0.3s ease',
        }}
      />
    </span>
  );
}
