import { match } from 'ts-pattern';
import type {
  CompanyImportResponse,
  EntryFieldChange,
  EntryFieldValue,
  FieldOptionCounts,
  FieldTotal,
  FieldValueInput,
  PipelineEntry as PipelineEntryRecord,
  PipelineFieldSummary,
  PipelineImportResponse,
  SkippedImportRecord,
} from '../../../generated/storage/types.gen';
import { unwrap } from '../../utils';
import type { MacroClient } from '../../utils/client';
import { Company } from './company';
import { Contact } from './contact';
import type { CrmPipeline } from './pipeline';

/**
 * A value to write into a pipeline field, or to match one against: an option
 * label such as a stage (`'Negotiation'`), a person as `'me'`, an email or a
 * `macro|` user id, a number, true/false, a date (`'2026-10-12'`), a list for
 * a field holding several values (in a filter, any of them matches), or
 * `null` to empty the field (in a filter, to match an empty field).
 */
export type PipelineFieldInput = string | number | boolean | string[] | null;

/** Pipeline fields by name (case-insensitive), each with what to write or match. */
export type PipelineFieldInputs = Record<string, PipelineFieldInput>;

/** A stored pipeline field value, tagged with its kind: `labels` for a stage or other select, `references` for people (`macro|` user ids). */
export type PipelineFieldValue = EntryFieldValue;

/** A field of a pipeline as entries and filters name it. */
export type PipelineField = PipelineFieldSummary;

/**
 * A person, contact or company a pipeline field names, as plain values: its
 * id, display name and email (a person's or contact's; a company has none).
 * `name` and `email` are `undefined` when unknown or not visible.
 */
export type PipelineRef = {
  id: string;
  name: string | undefined;
  email: string | undefined;
};

/**
 * A pipeline field's value as plain data: text as a string, a number, true or
 * false, a date as `'2026-10-12'` (a full ISO date-time when it has a time of
 * day), a date range as `'start/end'`, a single select (Stage) as its label,
 * tags and links as string arrays, and people, contacts and companies as
 * {@link PipelineRef}s. Write any of these straight into a database row.
 */
export type PipelineValue =
  | string
  | number
  | boolean
  | string[]
  | PipelineRef[];

/**
 * A field's value before and after an update; `undefined` when empty. A
 * monetary field also carries the currency code of each amount.
 */
export type PipelineFieldChange = {
  field: string;
  before: PipelineFieldValue | undefined;
  after: PipelineFieldValue | undefined;
  beforeCurrency?: string;
  afterCurrency?: string;
};

/** The company or contact an entry tracks, or a contact's email to add (in a company pipeline, its company). */
export type PipelineRecordInput = Company | Contact | { email: string };

/** Matched entries per option of a single-select field such as Stage, and how many have it empty. */
export type PipelineOptionCounts = FieldOptionCounts;

/** The sum of a number field such as Revenue over the matched entries. */
export type PipelineFieldTotal = FieldTotal;

/** A CSV row an import could not add: the company's domain or the contact's email, and why. */
export type PipelineImportSkip = SkippedImportRecord;

/** What a CSV import into a pipeline did. */
export type PipelineImport = Omit<
  PipelineImportResponse,
  'pipelineId' | 'pipelineName'
> & {
  /** The pipeline filled. */
  pipeline: CrmPipeline;
};

/** What a companies CSV import did. */
export type CompanyImport = Omit<CompanyImportResponse, 'pipeline'> & {
  /** The entries made from the CSV's Stage, Owner and Revenue, when it had any. */
  pipeline: PipelineImport | undefined;
};

/** @internal The wire form of named field values. */
export function fieldInputs(set: PipelineFieldInputs): FieldValueInput[] {
  return Object.entries(set).map(([field, input]) => {
    if (input === null) return { field };
    if (Array.isArray(input)) return { field, values: input };
    return { field, value: String(input) };
  });
}

/** @internal A pipeline import with its pipeline as a handle. */
export function pipelineImport(
  pipeline: CrmPipeline,
  outcome: PipelineImportResponse,
): PipelineImport {
  const { pipelineId: _id, pipelineName: _name, ...counts } = outcome;
  return { ...counts, pipeline };
}

/**
 * One entry of a CRM pipeline (a deal): the company or contact it tracks
 * (none in a generic pipeline of free-form rows) and its fields by name. Change it with {@link PipelineEntry.update} or take it
 * out with {@link PipelineEntry.remove}.
 *
 * @mcp-exclude Built from a pipeline listing; use CrmPipeline.updateEntries and removeRecords.
 */
export class PipelineEntry {
  private constructor(
    private readonly client: MacroClient,
    /** The pipeline holding it. */
    readonly pipeline: CrmPipeline,
    /** Entry identity within the pipeline. */
    readonly id: string,
    /** The company or contact it tracks; `undefined` in a generic pipeline. */
    readonly record: Company | Contact | undefined,
    /** The record's name; `undefined` when the caller cannot see it or there is none. */
    readonly recordName: string | undefined,
    /** A company's domain or a contact's email. */
    readonly recordDetail: string | undefined,
    /**
     * Its fields that hold a value, by name, in the stored tagged form
     * (`{ type: 'date', value: '2026-10-12T00:00:00Z' }`). For plain values
     * use {@link PipelineEntry.values} or the getters ({@link PipelineEntry.date},
     * {@link PipelineEntry.text}, {@link PipelineEntry.email}, ...).
     */
    readonly rawFields: Record<string, PipelineFieldValue>,
    /** The pipeline's field summaries, when the response that built it carried them. */
    private readonly summaries: PipelineField[] = [],
    /**
     * When it was added (ISO date-time); set on entries from
     * {@link CrmPipeline.find}, `undefined` elsewhere.
     */
    readonly createdAt: string | undefined = undefined,
    /** Its newest change; set on entries from {@link CrmPipeline.find}. */
    readonly updatedAt: string | undefined = undefined,
    /**
     * When it entered its current Stage; set on entries from
     * {@link CrmPipeline.find}. Pair with `find({ inStageLongerThanDays })`
     * for what is stuck.
     */
    readonly stageEnteredAt: string | undefined = undefined,
  ) {}

  /**
   * @deprecated The stored tagged form, kept for older programs: the same
   * object as {@link PipelineEntry.rawFields}. `String(field)` of one is not
   * its value; use {@link PipelineEntry.values} or a getter instead.
   */
  get fields(): Record<string, PipelineFieldValue> {
    return this.rawFields;
  }

  /** The stored value of `field` (case-insensitive), or `undefined` when empty. */
  private raw(field: string): PipelineFieldValue | undefined {
    if (field in this.rawFields) return this.rawFields[field];
    const wanted = field.toLowerCase();
    const key = Object.keys(this.rawFields).find(
      (name) => name.toLowerCase() === wanted,
    );
    return key === undefined ? undefined : this.rawFields[key];
  }

  /** The field summary of `field` (case-insensitive), when known. */
  private summary(field: string): PipelineField | undefined {
    const wanted = field.toLowerCase();
    return this.summaries.find((s) => s.name.toLowerCase() === wanted);
  }

  /**
   * A date field as `'2026-10-12'` (a full ISO date-time when it has a time
   * of day); `undefined` when empty or not a date. Insert it as is into a
   * database date column.
   *
   * @readonly
   */
  date(field: string): string | undefined {
    const value = this.raw(field);
    return value?.type === 'date' ? isoDate(value.value) : undefined;
  }

  /**
   * A number field's number; `undefined` when empty or not a number.
   *
   * @readonly
   */
  number(field: string): number | undefined {
    const value = this.raw(field);
    return value?.type === 'number' ? value.value : undefined;
  }

  /**
   * A select or tags field's labels (a Stage gives one); `[]` when empty.
   *
   * @readonly
   */
  labels(field: string): string[] {
    const value = this.raw(field);
    return value?.type === 'labels' ? [...value.value] : [];
  }

  /**
   * Any field as display text: text as is, a number or true/false spelled
   * out, a date as {@link PipelineEntry.date} gives it, labels and links
   * joined with `, `. People, contacts and companies give their ids here;
   * use {@link PipelineEntry.people} for names and emails. `undefined` when
   * empty.
   *
   * @readonly
   */
  text(field: string): string | undefined {
    const value = this.raw(field);
    if (value === undefined) return undefined;
    const plain = plainValue(value, this.summary(field));
    if (Array.isArray(plain)) return plain.join(', ');
    return String(plain);
  }

  /**
   * The people, contacts or companies a field names, each as
   * `{ id, name, email }` (a company's `email` is `undefined`); `[]` when
   * empty or not such a field.
   *
   * @readonly
   */
  async people(field: string): Promise<PipelineRef[]> {
    const value = this.raw(field);
    if (value?.type !== 'references') return [];
    return resolveRefs(this.client, value.value, this.summary(field)?.type);
  }

  /**
   * The email a field holds: a person's or contact's (the first, when it
   * names several), or a text field's text when it is an email address.
   * `undefined` otherwise.
   *
   * @readonly
   */
  async email(field: string): Promise<string | undefined> {
    const value = this.raw(field);
    if (value?.type === 'text')
      return EMAIL.test(value.value.trim()) ? value.value.trim() : undefined;
    return (await this.people(field)).find((ref) => ref.email)?.email;
  }

  /**
   * Every field that holds a value, by name, as plain data
   * ({@link PipelineValue}): dates as ISO strings, a Stage as its label,
   * people, contacts and companies as `{ id, name, email }`. Pass it, or one
   * of its values, straight into a database insert; no string tricks needed.
   *
   * @readonly
   */
  async values(): Promise<Record<string, PipelineValue>> {
    const entries = await Promise.all(
      Object.entries(this.rawFields).map(
        async ([name, value]): Promise<[string, PipelineValue]> => [
          name,
          value.type === 'references'
            ? await resolveRefs(
                this.client,
                value.value,
                this.summary(name)?.type,
              )
            : plainValue(value, this.summary(name)),
        ],
      ),
    );
    return Object.fromEntries(entries);
  }

  /** @internal Seed from a workflow response of a pipeline tracking `recordType`, or nothing. */
  static from(
    client: MacroClient,
    pipeline: CrmPipeline,
    recordType: 'company' | 'contact' | null | undefined,
    entry: Pick<PipelineEntryRecord, 'entryId' | 'record'> & {
      fields?: PipelineEntryRecord['fields'];
    } & EntryDates,
    summaries: PipelineField[] = [],
  ): PipelineEntry {
    return new PipelineEntry(
      client,
      pipeline,
      entry.entryId,
      trackedRecord(client, recordType, entry.record?.id),
      entry.record?.name ?? undefined,
      entry.record?.detail ?? undefined,
      entry.fields ?? {},
      summaries,
      entry.createdAt ?? undefined,
      entry.updatedAt ?? undefined,
      entry.stageEnteredAt ?? undefined,
    );
  }

  /**
   * Set fields by name: a stage by its label, a person as `'me'` or an email,
   * `null` to empty. Pass `baseVersion` (from {@link CrmPipeline.find}) to
   * refuse the change if the pipeline changed since.
   */
  async update(
    set: PipelineFieldInputs,
    options: { baseVersion?: number } = {},
  ): Promise<{
    entry: PipelineEntry;
    changes: PipelineFieldChange[];
    version: number | undefined;
  }> {
    const { updated, version } = await this.pipeline.updateEntries(
      [{ entry: this, set }],
      options,
    );
    const [change] = updated;
    if (!change) throw new Error('The update returned no entry');
    return { ...change, version };
  }

  /** Delete this entry; its company or contact stays in the CRM. */
  async remove(): Promise<void> {
    await this.pipeline.removeRecords([this]);
  }

  /** Serialize identity and the values read, without an authenticated client. */
  toJSON() {
    return {
      id: this.id,
      pipelineId: this.pipeline.id,
      record: this.record && {
        id: this.record.id,
        name: this.recordName,
        detail: this.recordDetail,
      },
      fields: this.rawFields,
      createdAt: this.createdAt,
      updatedAt: this.updatedAt,
      stageEnteredAt: this.stageEnteredAt,
    };
  }
}

/**
 * An entry's dates as a find answers them. Until the generated storage
 * types are regenerated from the server, they are read off the record here.
 */
type EntryDates = {
  createdAt?: string | null;
  updatedAt?: string | null;
  stageEnteredAt?: string | null;
};

/** A plausible email address, for a text field that holds one. */
const EMAIL = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

/** The `macro|` prefix of a person's user id; the rest is their email. */
const USER_ID_PREFIX = 'macro|';

/** A stored date-time at midnight UTC: a date with no time of day. */
const MIDNIGHT_UTC = /^(\d{4}-\d{2}-\d{2})T00:00(:00(\.0+)?)?(Z|[+-]00:?00)$/;

/** A date-time as an ISO date when it has no time of day, else as stored. */
function isoDate(value: string): string {
  return MIDNIGHT_UTC.exec(value)?.[1] ?? value;
}

/** A stored value as plain data; references stay ids (see {@link resolveRefs}). */
function plainValue(
  value: PipelineFieldValue,
  summary: PipelineField | undefined,
): PipelineValue {
  return match(value)
    .with({ type: 'date' }, ({ value }) => isoDate(value))
    .with({ type: 'labels' }, ({ value }) =>
      summary?.multiple === false || (!summary && value.length === 1)
        ? (value[0] ?? '')
        : [...value],
    )
    .with({ type: 'links' }, { type: 'references' }, ({ value }) => [...value])
    .with(
      { type: 'text' },
      { type: 'number' },
      { type: 'checkbox' },
      { type: 'date_range' },
      ({ value }) => value,
    )
    .exhaustive(() => '');
}

/**
 * Referenced people, contacts and companies with their names and emails.
 * People's names come in one auth call; contacts and companies load each.
 * A reference that cannot be read keeps its id with no name or email.
 */
async function resolveRefs(
  client: MacroClient,
  ids: string[],
  kind: PipelineField['type'] | undefined,
): Promise<PipelineRef[]> {
  const people = ids.filter((id) => id.startsWith(USER_ID_PREFIX));
  const names = new Map<string, string>();
  if (people.length > 0) {
    try {
      const { names: found } = unwrap(
        await client.auth.getUserNamesWithEmail({
          body: { user_ids: people },
        }),
      );
      for (const user of found) {
        const full = [user.first_name, user.last_name]
          .filter(Boolean)
          .join(' ');
        if (full) names.set(user.id, full);
      }
    } catch {
      // Names are a nicety: the email is in the id.
    }
  }
  return Promise.all(
    ids.map(async (id): Promise<PipelineRef> => {
      if (id.startsWith(USER_ID_PREFIX))
        return {
          id,
          name: names.get(id),
          email: id.slice(USER_ID_PREFIX.length),
        };
      try {
        if (kind === 'contact') {
          const contact = Contact.byId(client, id);
          return {
            id,
            name: (await contact.name()) ?? undefined,
            email: (await contact.email()) ?? undefined,
          };
        }
        if (kind === 'company') {
          const company = Company.byId(client, id);
          return {
            id,
            name: (await company.name()) ?? undefined,
            email: undefined,
          };
        }
      } catch {
        // Not visible to the caller: the id alone.
      }
      return { id, name: undefined, email: undefined };
    }),
  );
}

/** The handle of an entry's tracked record, if the pipeline tracks one. */
function trackedRecord(
  client: MacroClient,
  recordType: 'company' | 'contact' | null | undefined,
  id: string | undefined,
): Company | Contact | undefined {
  if (id === undefined || !recordType) return undefined;
  return recordType === 'company'
    ? Company.byId(client, id)
    : Contact.byId(client, id);
}

/** @internal A field change with absent values as `undefined`. */
export function fieldChange(change: EntryFieldChange): PipelineFieldChange {
  return {
    field: change.field,
    before: change.before ?? undefined,
    after: change.after ?? undefined,
    ...(change.beforeCurrency ? { beforeCurrency: change.beforeCurrency } : {}),
    ...(change.afterCurrency ? { afterCurrency: change.afterCurrency } : {}),
  };
}
