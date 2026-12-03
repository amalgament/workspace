import type {
  ColumnDetail,
  DatabaseDetail,
  ResultSet,
  SqlCell,
  TableDetail,
} from '../../../generated/storage/types.gen';
import { fieldsOf, strict, strictArray, strictValue } from '../../utils/strict';
import type { DatabaseQueryResult, QueryColumn, QueryResultSet } from './query';

/**
 * One column of {@link DatabaseSchemaTable}: the API's column record plus
 * its `name`, the label SQL calls it by.
 */
export type DatabaseSchemaColumn = ColumnDetail & {
  /** The column's display name, which SQL refers to it by (quote it). */
  name: string;
};

/**
 * One table of {@link DatabaseSchema}: the API's table record plus its
 * `name` and named columns.
 */
export type DatabaseSchemaTable = Omit<TableDetail, 'columns'> & {
  /**
   * The table's display name; with the database as the query's scope,
   * `FROM "<name>"` reads it.
   */
  name: string;
  /** Columns in display order. */
  columns: DatabaseSchemaColumn[];
};

/**
 * A database's schema from {@link Database.schema}: the database record, the
 * caller's access, and each table with its columns and views. Tables and
 * columns carry a `name`; reading a field they lack throws, naming the fields.
 */
export type DatabaseSchema = Omit<DatabaseDetail, 'tables'> & {
  /** Tables in tab order. */
  tables: DatabaseSchemaTable[];
};

const RESULT_FIELDS = fieldsOf<DatabaseQueryResult>({
  result: true,
  changesApplied: true,
  insertedRows: true,
  newVersions: true,
  readVersions: true,
  truncatedTables: true,
  statement: true,
});

const RESULT_SET_FIELDS = fieldsOf<QueryResultSet>({
  columns: true,
  rows: true,
  sourceTable: true,
  rowHandles: true,
});

const RESULT_COLUMN_FIELDS = fieldsOf<QueryColumn>({
  kind: true,
  name: true,
  options: true,
  relatedTable: true,
  target: true,
});

const SCHEMA_FIELDS = fieldsOf<DatabaseSchema>({
  database: true,
  grant: true,
  tables: true,
});

const TABLE_FIELDS = fieldsOf<DatabaseSchemaTable>({
  name: true,
  table: true,
  sql_name: true,
  columns: true,
  views: true,
});

const COLUMN_FIELDS = fieldsOf<DatabaseSchemaColumn>({
  name: true,
  column: true,
  definition: true,
  sql_name: true,
  writable: true,
  shared_outside_database: true,
});

const ROWS_HINT =
  'Rows are on `.result`, which a statement that returns none leaves out: ' +
  '`const rows = (await db.query(sql)).result?.rows ?? []`. Each row is an array ' +
  'of `{ type, value }` cells in `result.columns` order.';

const COUNT_HINT =
  'A write counts its changes in `.changesApplied`; a SELECT has ' +
  '`.result?.rows.length` rows.';

const NAME_HINT = 'Its name is `.name`.';

/** The hint for a wrong key on a query result. */
function resultHint(key: string): string | undefined {
  if (['rows', 'columns', 'rowHandles', 'sourceTable'].includes(key)) {
    return ROWS_HINT;
  }
  if (['data', 'records', 'values', 'results', 'items'].includes(key)) {
    return ROWS_HINT;
  }
  if (
    ['count', 'rowCount', 'length', 'affectedRows', 'changes'].includes(key)
  ) {
    return COUNT_HINT;
  }
  return undefined;
}

/** The hint for a wrong key on a result set. */
function resultSetHint(key: string): string | undefined {
  if (['data', 'records', 'values', 'results', 'items'].includes(key)) {
    return 'Rows are `.rows`: arrays of `{ type, value }` cells in `.columns` order.';
  }
  if (['count', 'rowCount', 'length'].includes(key)) {
    return 'It has `.rows.length` rows.';
  }
  return undefined;
}

/** The hint for a wrong key on a schema table. */
function tableHint(key: string): string | undefined {
  if (['title', 'displayName', 'tableName', 'label'].includes(key)) {
    return NAME_HINT;
  }
  if (key === 'id') return 'Its id is `.table.id`.';
  if (['rows', 'rowCount', 'count'].includes(key)) {
    return (
      'The schema holds no rows; count them with SQL: ' +
      "`await db.query('SELECT COUNT(*) AS n FROM \"' + table.name + '\"')`."
    );
  }
  if (key === 'fields') return 'Its columns are `.columns`.';
  return undefined;
}

/** The hint for a wrong key on a schema column. */
function columnHint(key: string): string | undefined {
  if (['title', 'displayName', 'columnName', 'label'].includes(key)) {
    return NAME_HINT;
  }
  if (key === 'id') return 'Its id is `.column.id`.';
  if (['type', 'dataType', 'data_type', 'kind'].includes(key)) {
    return 'Its type is `.definition.definition.data_type`.';
  }
  return undefined;
}

/** The hint for a wrong key on a result column. */
function resultColumnHint(key: string): string | undefined {
  if (['type', 'dataType'].includes(key)) {
    return 'What its cells hold is `.kind`.';
  }
  if (['title', 'label', 'alias'].includes(key)) return NAME_HINT;
  return undefined;
}

const CELL_PRIMITIVE =
  'A query result cell is an object `{ type, value }`, not its value (the ' +
  'program used it as a string or number). Read `cell?.value`; an empty cell is null.';

/** A tagged cell that refuses misreads. */
function strictCell(cell: SqlCell): SqlCell {
  return strictValue(cell, {
    type: 'SqlCell',
    fields: ['type', 'value'],
    hint: () => 'A cell is `{ type, value }`: read `.value`.',
    primitive: CELL_PRIMITIVE,
  });
}

/**
 * The index of the result column a row key names: the one column spelled
 * exactly so, else the one matching it case-insensitively. `undefined` when
 * none, or several, do: then which cell is meant is not certain.
 */
function columnIndex(
  columns: readonly { name: string }[],
  key: string,
): number | undefined {
  const names = columns.map((column) => column.name);
  const exact = names.flatMap((name, index) => (name === key ? [index] : []));
  if (exact.length === 1) return exact[0];
  if (exact.length > 1) return undefined;
  const folded = key.toLowerCase();
  const loose = names.flatMap((name, index) =>
    name.toLowerCase() === folded ? [index] : [],
  );
  return loose.length === 1 ? loose[0] : undefined;
}

/** The message for a column name read on a row, naming the index to read. */
function rowMisread(columns: readonly { name: string }[], key: string): string {
  const names = columns.map((column) => column.name);
  const exact = names.indexOf(key);
  const index =
    exact >= 0
      ? exact
      : names.findIndex((name) => name.toLowerCase() === key.toLowerCase());
  const opening =
    `A query result row is an array of cells in column order, not an object ` +
    `keyed by column name (the program read .${key} on it).`;
  const listed = `This result's columns: ${names.join(', ') || '(none)'}.`;
  if (index >= 0) {
    return (
      `${opening} Column "${names[index]}" is at index ${index}: read ` +
      `\`row[${index}]?.value\` (each cell is \`{ type, value }\`, null when empty). ${listed}`
    );
  }
  return (
    `${opening} No result column is named "${key}". ${listed} Find a column's ` +
    `index with \`result.columns.findIndex((column) => column.name === 'name')\` ` +
    `and read \`row[index]?.value\`.`
  );
}

/**
 * Result rows. A row is an array of `{ type, value }` cells in column order,
 * and also reads a column by its name or alias as that cell's plain value
 * (`row.cnt` is `row[0]?.value`, null when empty), so code written either way
 * gets the real value. A key no column, or more than one column, answers to
 * fails naming the cell to read.
 */
export function strictRows(
  rows: ResultSet['rows'],
  columns: readonly { name: string }[],
): ResultSet['rows'] {
  const row = (cells: (SqlCell | null)[]) =>
    strictArray(cells, {
      unknown: (key) => rowMisread(columns, key),
      resolve: (key) => {
        const index = columnIndex(columns, key);
        if (index === undefined) return undefined;
        return { value: cells[index]?.value ?? null };
      },
      item: (cell) => (cell === null ? cell : strictCell(cell)),
      primitive:
        'A query result row is an array of `{ type, value }` cells (the program ' +
        'used it as a string or number). Read a cell: `row[0]?.value`.',
    });
  return strictArray(rows, {
    unknown: (key) =>
      `\`rows\` is an array of rows (the program read .${key} on it). ` +
      `It has \`rows.length\` rows; each row is an array of \`{ type, value }\` cells in column order.`,
    item: (cells) => row(cells),
  });
}

/** A result column that refuses misreads. */
export function strictResultColumn<T extends QueryColumn>(column: T): T {
  return strict(column, {
    type: 'QueryColumn',
    fields: RESULT_COLUMN_FIELDS,
    hint: resultColumnHint,
  });
}

/** A result set that refuses misreads. */
export function strictResultSet(result: QueryResultSet): QueryResultSet {
  return strict(result, {
    type: 'QueryResultSet',
    fields: RESULT_SET_FIELDS,
    hint: resultSetHint,
  });
}

/**
 * A query result that refuses misreads. `.rows` and `.columns` read the
 * result set's (`result.rows` is `result.result.rows`) when the statement
 * returned one; for a statement that returned none they throw, naming
 * `.result` and `.changesApplied`.
 */
export function strictQueryResult(
  result: DatabaseQueryResult,
): DatabaseQueryResult {
  return strict(result, {
    type: 'DatabaseQueryResult',
    fields: RESULT_FIELDS,
    hint: resultHint,
    resolve: (key) => {
      if (!result.result) return undefined;
      if (key === 'rows') return { value: result.result.rows };
      if (key === 'columns') return { value: result.result.columns };
      return undefined;
    },
  });
}

/**
 * The API's database detail as a {@link DatabaseSchema}: tables and columns
 * gain the `name` their handles' `name()` returns, and every level refuses
 * misreads.
 */
export function databaseSchema(detail: DatabaseDetail): DatabaseSchema {
  // A partial record (a test double) passes through with what it has.
  const tables = (detail.tables ?? []).map((table) =>
    strict<DatabaseSchemaTable>(
      {
        ...table,
        name: table.table.name,
        columns: (table.columns ?? []).map((column) =>
          strict<DatabaseSchemaColumn>(
            {
              ...column,
              name:
                column.column.display_name ??
                column.definition.definition.display_name,
            },
            {
              type: 'DatabaseSchemaColumn',
              fields: COLUMN_FIELDS,
              hint: columnHint,
            },
          ),
        ),
      },
      { type: 'DatabaseSchemaTable', fields: TABLE_FIELDS, hint: tableHint },
    ),
  );
  return strict<DatabaseSchema>(
    { ...detail, tables },
    { type: 'DatabaseSchema', fields: SCHEMA_FIELDS },
  );
}
