import type {
  BulkUpdateEntityPropertyOptionsResponse,
  EntityPropertyWithDefinition,
  PropertyTargetEntityType as PropertyEntityType,
  PropertyTargetReference,
  SetPropertyValue,
} from '../../generated/properties/types.gen';
import type { FavoriteEntityRef } from '../../generated/storage/types.gen';
import { Lazy, MacroError, unwrap } from '../utils';
import type { MacroClient } from '../utils/client';
import type { PropertyDefinition } from './properties/property-definition';
import type { PropertyOption } from './properties/property-option';

/** How the entity-addressed APIs (favorites) identify an entity's type. */
export type MacroEntityType = FavoriteEntityRef['entityType'];

/** An entity that can be added to and removed from the user's favorites. */
export interface Favoritable {
  favorite(): Promise<this>;
  unfavorite(): Promise<this>;
}

/** A favoritable entity that also carries user-defined properties. */
export interface Propertied extends Favoritable {
  properties(opts?: {
    includeMetadata?: boolean;
  }): Promise<EntityPropertyWithDefinition[]>;
  setProperty(
    property: PropertyDefinition,
    value?: SetPropertyValue,
  ): Promise<void>;
  deleteProperty(assignment: EntityPropertyWithDefinition): Promise<void>;
}

/** A delta to apply to one multi-select property. */
export interface PropertyOptionDelta {
  /** The multi-select property definition to update. */
  property: PropertyDefinition;
  /** Options to add to the property's current selection. */
  add?: PropertyOption[];
  /** Options to remove from the property's current selection. */
  remove?: PropertyOption[];
}

/** `null` folded into `undefined`, so optional API fields read naturally. */
type Normalized<V> = null extends V
  ? NonNullable<V> | undefined
  : undefined extends V
    ? NonNullable<V> | undefined
    : V;

/**
 * The property reads a function accessor answers normally: calling it
 * (`call`, `apply`, `bind`) and the reads inspectors and type checks make.
 * Every other string key is a mistake, such as `.startsWith` or `.length`.
 */
const ACCESSOR_KEYS = new Set<PropertyKey>([
  'apply',
  'bind',
  'call',
  'constructor',
  'name',
  'prototype',
]);

/** Symbols read when a value is used as a string, number, list or promise. */
const VALUE_SYMBOLS = new Set<PropertyKey>([
  Symbol.toPrimitive,
  Symbol.iterator,
  Symbol.asyncIterator,
]);

/** What the program did with the accessor, for the error message. */
function misuse(key: string | symbol): string {
  if (key === Symbol.toPrimitive || key === 'toString' || key === 'valueOf') {
    return 'used it as a string or number';
  }
  if (key === 'then') return 'awaited it without calling it';
  if (key === 'toJSON') return 'put it in JSON';
  if (key === Symbol.iterator || key === Symbol.asyncIterator) {
    return 'iterated over it';
  }
  if (typeof key === 'symbol') return `read ${String(key)} on it`;
  return /^\d+$/.test(key) ? `read [${key}] on it` : `read .${key} on it`;
}

/**
 * The entity's class name for an error message. Bundles minify class names
 * (code mode's does, to two or three letters), so a name that is not a plain
 * PascalCase word of four letters or more falls back to the handle's
 * `entityType` (`email_thread` reads `EmailThread`), or none.
 */
function entityTypeName(entity: object): string | undefined {
  const className = entity.constructor.name;
  const plain = /^[A-Z][a-z]+(?:[A-Z][a-z0-9]+)*$/.test(className);
  if (plain && className.length >= 4) return className;

  const entityType: unknown = Reflect.get(entity, 'entityType');
  if (typeof entityType !== 'string') return undefined;
  return entityType
    .split('_')
    .map((word) => word.charAt(0).toUpperCase() + word.slice(1))
    .join('');
}

/**
 * Wrap a field accessor so that treating it as the value it loads fails at
 * once, naming the fix. Programs (often model-written JavaScript with no type
 * check) write `db.name.startsWith('X')` or `` `${db.name}` ``; without this,
 * a check like `db.name.length` quietly reads the function's own `length` and
 * the program reports wrong results. Calling the accessor, `typeof`, and
 * inspection are unchanged. `db.name === 'X'` cannot be trapped and stays false.
 */
function guardAccessor<T>(
  entity: object,
  read: () => Promise<T>,
  method?: string,
  typeName?: string,
): () => Promise<T> {
  // The property this accessor is stored under, looked up only when needed.
  const fieldName = () => {
    const record = entity as Record<string, unknown>;
    return (
      method ??
      Object.keys(record).find((name) => record[name] === accessor) ??
      'field'
    );
  };

  const accessor: () => Promise<T> = new Proxy(read, {
    get(target, key, receiver) {
      const allowed =
        typeof key === 'symbol'
          ? !VALUE_SYMBOLS.has(key)
          : ACCESSOR_KEYS.has(key);
      // Native bind reads the function's `length`, which is a misuse when a
      // program reads it, so bind the target and guard the bound accessor.
      if (key === 'bind') {
        return (thisArg: unknown) =>
          guardAccessor(entity, target.bind(thisArg), fieldName(), typeName);
      }
      if (allowed) return Reflect.get(target, key, receiver);

      const field = fieldName();
      const type = typeName ?? entityTypeName(entity);
      const subject =
        type === undefined ? `This handle's ${field}` : `${type}.${field}`;
      const variable =
        type === undefined
          ? 'item'
          : type.charAt(0).toLowerCase() + type.slice(1);
      throw new MacroError(
        `${subject} is an async method, not a value (the program ${misuse(key)}). ` +
          `Call it and await the result: \`await ${variable}.${field}()\`. ` +
          `To filter or sort a list by it, read each value first: ` +
          `\`const rows = await Promise.all(items.map(async (item) => ({ item, ${field}: await item.${field}() })))\`.`,
      );
    },
  });
  return accessor;
}

/**
 * Guard a class's own async accessor method the way {@link MacroEntity.field}
 * accessors are guarded, for handles whose `name()` is a hand-written method.
 * Call it from the class's static block:
 * `static { guardMethod(DatabaseTable, 'name', 'DatabaseTable'); }`; the
 * name is spelled out because bundles minify class names. Each instance gets
 * one guarded, bound accessor, so `x.name === x.name`.
 */
export function guardMethod(
  type: { readonly prototype: object },
  method: string,
  typeName: string,
): void {
  const original: unknown = Reflect.get(type.prototype, method);
  if (typeof original !== 'function') {
    throw new TypeError(`${method} is not a method of this class`);
  }

  const accessors = new WeakMap<object, () => Promise<unknown>>();
  Object.defineProperty(type.prototype, method, {
    configurable: true,
    enumerable: false,
    get(this: object) {
      let accessor = accessors.get(this);
      if (accessor === undefined) {
        accessor = guardAccessor(
          this,
          original.bind(this) as () => Promise<unknown>,
          method,
          typeName,
        );
        accessors.set(this, accessor);
      }
      return accessor;
    },
  });
}

/**
 * Base for entity handles: a free-to-construct `(client, id)` pair whose
 * detail record loads lazily on first field access and is dropped after any
 * mutation. Subclasses implement {@link fetch} and build their surface from
 * {@link field} and {@link mutate}.
 */
export abstract class MacroEntity<Detail> {
  protected readonly detail: Lazy<Detail>;

  protected constructor(
    protected readonly client: MacroClient,
    public readonly id: string,
    seed?: Detail,
  ) {
    this.detail = new Lazy(() => this.fetch(), seed);
  }

  /** Load the detail record backing {@link field} accessors. */
  protected abstract fetch(): Promise<Detail>;

  /** A lazy accessor for one detail field, `null` normalized to `undefined`. */
  protected field<K extends keyof Detail>(
    key: K,
  ): () => Promise<Normalized<Detail[K]>> {
    return guardAccessor(
      this,
      async () =>
        ((await this.detail.get())[key] ?? undefined) as Normalized<Detail[K]>,
    );
  }

  /**
   * Like {@link field}, but maps the raw value through `map` before returning.
   * Used to expose an id field as a handle to the entity it references, e.g.
   * `this.mappedField('owner', (id) => User.byId(this.client, id))`.
   */
  protected mappedField<K extends keyof Detail, T>(
    key: K,
    map: (value: Normalized<Detail[K]>) => T,
  ): () => Promise<T> {
    return guardAccessor(this, async () =>
      map(
        ((await this.detail.get())[key] ?? undefined) as Normalized<Detail[K]>,
      ),
    );
  }

  toJSON(): { id: string; detail?: Detail } {
    const detail = this.detail.peek();
    return detail === undefined ? { id: this.id } : { id: this.id, detail };
  }

  /** Run a write, unwrap it, and drop the cached detail so reads refetch. */
  protected async mutate<TData>(
    fn: (client: MacroClient) => Promise<{
      data?: TData;
      error?: unknown;
      response?: Response;
    }>,
  ): Promise<TData> {
    const out = unwrap(await fn(this.client));
    this.detail.clear();
    return out;
  }
}

/** An entity the favorites API can address, and so can be (un)favorited. */
export abstract class FavoritableEntity<Detail>
  extends MacroEntity<Detail>
  implements Favoritable
{
  /** How the entity-addressed APIs (favorites) identify this entity's type. */
  abstract readonly entityType: MacroEntityType;

  /**
   * Read the caller's effective permission on this entity.
   *
   * @readonly
   */
  async permission() {
    return unwrap(
      await this.client.storage.getEntityPermission({
        path: { entity_type: this.entityType, entity_id: this.id },
      }),
    );
  }

  /**
   * Add this entity to the user's favorites. Returns this handle for chaining.
   * Plain unwrap: favoriting alters the user's favorites collection, not this
   * entity's own detail, so there's nothing cached to invalidate.
   *
   * @write
   * @idempotent
   */
  async favorite(): Promise<this> {
    unwrap(
      await this.client.storage.addFavorite({
        body: { entityId: this.id, entityType: this.entityType },
      }),
    );
    return this;
  }

  /**
   * Mute notifications about this item for the user only, as Mute in the app
   * does; with `until`, a snooze that ends then. Nobody else's notifications
   * change. Returns this handle for chaining.
   *
   * @write
   */
  async muteNotifications(opts?: {
    /** When notifications resume; must be in the future. Omit to mute until unmuted. */
    until?: Date;
  }): Promise<this> {
    unwrap(
      await this.client.notification.unsubscribeItem({
        path: { item_type: this.entityType, item_id: this.id },
        ...(opts?.until
          ? { query: { snoozed_until: opts.until.toISOString() } }
          : {}),
      }),
    );
    return this;
  }

  /** Resume notifications about this item, ending a mute or snooze. Returns this handle for chaining.
   *
   * @write
   */
  async unmuteNotifications(): Promise<this> {
    unwrap(
      await this.client.notification.removeUnsubscribeItem({
        path: { item_type: this.entityType, item_id: this.id },
      }),
    );
    return this;
  }

  /**
   * Remove this entity from the user's favorites. Returns this handle for chaining.
   *
   * @write
   * @idempotent
   */
  async unfavorite(): Promise<this> {
    unwrap(
      await this.client.storage.removeFavoriteByEntity({
        path: {
          entity_type: this.entityType,
          entity_id: this.id,
        },
      }),
    );
    return this;
  }
}

/** A favoritable entity that also carries user-defined properties. */
export abstract class PropertiedEntity<Detail>
  extends FavoritableEntity<Detail>
  implements Propertied
{
  /**
   * This entity's type in the properties service, which names types
   * differently from {@link entityType} (e.g. `THREAD` for `email_thread`).
   */
  protected abstract readonly propertyEntityType: PropertyEntityType;

  /**
   * This entity's reference for bulk property operations.
   *
   * @readonly
   */
  propertyReference(): PropertyTargetReference {
    return { entity_type: this.propertyEntityType, entity_id: this.id };
  }

  /**
   * The properties set on this entity, each with its definition, value, and options.
   *
   * @readonly
   */
  async properties(opts?: {
    includeMetadata?: boolean;
  }): Promise<EntityPropertyWithDefinition[]> {
    const { properties } = unwrap(
      await this.client.properties.getEntityProperties({
        path: {
          entity_type: this.propertyEntityType,
          entity_id: this.id,
        },
        query:
          opts?.includeMetadata !== undefined
            ? { include_metadata: opts.includeMetadata }
            : undefined,
      }),
    );
    return properties;
  }

  /**
   * Set a property value on this entity, or attach the property without a
   * value when `value` is omitted.
   *
   * @write
   * @idempotent
   */
  async setProperty(
    property: PropertyDefinition,
    value?: SetPropertyValue,
  ): Promise<void> {
    unwrap(
      await this.client.properties.setEntityProperty({
        path: {
          ...this.propertyReference(),
          property_id: property.id,
        },
        body: { value: value ?? null },
      }),
    );
  }

  /**
   * Apply multi-select option deltas atomically across this entity's properties.
   *
   * @write
   * @idempotent
   * @mcp-exclude Takes a handle built from a listing record, which an MCP call can't reference.
   */
  async updatePropertyOptions(
    changes: PropertyOptionDelta[],
  ): Promise<BulkUpdateEntityPropertyOptionsResponse> {
    return unwrap(
      await this.client.properties.bulkUpdateEntityPropertyOptions({
        path: this.propertyReference(),
        body: {
          properties: changes.map((change) => ({
            property_id: change.property.id,
            ...(change.add
              ? { add_option_ids: change.add.map((option) => option.id) }
              : {}),
            ...(change.remove
              ? { remove_option_ids: change.remove.map((option) => option.id) }
              : {}),
          })),
        },
      }),
    );
  }

  /**
   * Remove a property from this entity, given its {@link properties} entry.
   *
   * @destructive
   * @idempotent
   */
  async deleteProperty(
    assignment: EntityPropertyWithDefinition,
  ): Promise<void> {
    unwrap(
      await this.client.properties.deleteEntityProperty({
        path: { entity_property_id: assignment.property.id },
      }),
    );
  }
}
