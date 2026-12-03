import { MacroError } from './unwrap';

/**
 * Keys that serializers, `await`, inspectors and test matchers probe on any
 * value. Reading one that is absent is not a program's mistake, so it reads
 * `undefined` as usual.
 */
const PROBE_KEYS = new Set<string>([
  'then',
  'toJSON',
  'constructor',
  'asymmetricMatch',
  'nodeType',
  'tagName',
  'inspect',
  'size',
]);

/** Whether a missing key is one a runtime, not a program, reads. */
function probed(key: string): boolean {
  return (
    PROBE_KEYS.has(key) ||
    key.startsWith('_') ||
    key.startsWith('$') ||
    key.startsWith('@@') ||
    /^\d+$/.test(key)
  );
}

/** How a strict object explains a read of a field it does not have. */
export interface StrictShape {
  /** The type's name as the SDK documentation spells it. */
  type: string;
  /** Every field the type declares, present or optional. */
  fields: readonly string[];
  /** The right field or accessor for a wrong key, when there is one. */
  hint?: (key: string) => string | undefined;
  /**
   * The value a key the type lacks still answers, when its meaning is
   * certain (`result.rows` is `result.result.rows`). Not an own key: `in`,
   * spreading and JSON are unchanged.
   */
  resolve?: (key: string) => Resolved | undefined;
}

/** A value a strict object or array answers for a key it does not have. */
export interface Resolved {
  /** The value the key reads as. */
  value: unknown;
}

/**
 * Every key of `T`, checked by the compiler: the record must name each field
 * of the type and nothing else, so the list cannot drift from the type.
 */
export function fieldsOf<T>(record: { [K in keyof Required<T>]: true }) {
  return Object.keys(record) as (keyof T & string)[];
}

/**
 * Wrap an SDK result object so that reading a field it does not have fails at
 * once, naming the type's real fields and the right one to use. Model-written
 * programs carry no type check: `.title` on a schema table, or `.name` on a
 * record without one, reads `undefined`, and the program goes on to
 * report empty tables. Real fields (present, or declared and absent), symbols,
 * `in`, spreading, `Object.keys`, `JSON.stringify` and `await` are unchanged;
 * a key the shape resolves reads its one certain value; only the read of any
 * other unknown string key throws.
 */
export function strict<T extends object>(value: T, shape: StrictShape): T {
  const declared = new Set(shape.fields);
  return new Proxy(value, {
    get(target, key, receiver) {
      if (
        typeof key === 'symbol' ||
        Reflect.has(target, key) ||
        declared.has(key) ||
        probed(key)
      ) {
        return Reflect.get(target, key, receiver);
      }
      const resolved = shape.resolve?.(key);
      if (resolved) return resolved.value;
      const hint = shape.hint?.(key);
      throw new MacroError(
        `${shape.type} has no field \`${key}\` (the program read .${key} on it). ` +
          `Its fields: ${shape.fields.join(', ')}.` +
          (hint ? ` ${hint}` : '') +
          ` Its reference: \`ReadCodeDocs(["${shape.type}"])\`.`,
      );
    },
  });
}

/** How a strict array explains a misread item or a non-array key. */
export interface StrictArrayShape<T> {
  /** The message for a read of a key arrays do not have. */
  unknown: (key: string) => string;
  /** Wraps each item as it is read; the same item reads as the same wrapper. */
  item?: (item: T, index: number) => T;
  /** The message when the program turns the array into a string or number. */
  primitive?: string;
  /**
   * The value a key arrays do not have still answers, when its meaning is
   * certain (a result row's column alias). `in`, spreading and JSON are
   * unchanged.
   */
  resolve?: (key: string) => Resolved | undefined;
}

/**
 * Wrap an array the way {@link strict} wraps an object: indexes, `length` and
 * every array method work, a key the shape resolves (a result row's column
 * alias, `row.cnt`) reads its value, and reading any other key no array has
 * throws the shape's message.
 */
export function strictArray<T>(items: T[], shape: StrictArrayShape<T>): T[] {
  const wrapped = new WeakMap<object, T>();
  return new Proxy(items, {
    get(target, key, receiver) {
      if (key === Symbol.toPrimitive && shape.primitive) {
        const message = shape.primitive;
        return () => {
          throw new MacroError(message);
        };
      }
      if (typeof key === 'symbol') return Reflect.get(target, key, receiver);
      if (shape.item && /^\d+$/.test(key)) {
        const index = Number(key);
        const raw = target[index];
        if (raw === undefined || raw === null || typeof raw !== 'object') {
          return raw;
        }
        let item = wrapped.get(raw);
        if (item === undefined) {
          item = shape.item(raw, index);
          wrapped.set(raw, item);
        }
        return item;
      }
      if (Reflect.has(target, key) || probed(key)) {
        return Reflect.get(target, key, receiver);
      }
      const resolved = shape.resolve?.(key);
      if (resolved) return resolved.value;
      throw new MacroError(shape.unknown(key));
    },
  });
}

/**
 * Like {@link strict}, and also refuses to be used as a string or number:
 * a tagged value such as a query cell (`{ type, value }`) added to a total
 * would otherwise make `"0[object Object]"`.
 */
export function strictValue<T extends object>(
  value: T,
  shape: StrictShape & { primitive: string },
): T {
  const inner = strict(value, shape);
  return new Proxy(inner, {
    get(target, key, receiver) {
      if (key === Symbol.toPrimitive || key === 'valueOf') {
        return () => {
          throw new MacroError(shape.primitive);
        };
      }
      return Reflect.get(target, key, receiver);
    },
  });
}
