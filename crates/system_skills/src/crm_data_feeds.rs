//! System skill for writing an app that runs on its own and keeps the CRM
//! current: the `worker.crm` and `worker.pipeline` calls.

use prompt::StaticPrompt;

use crate::SystemSkill;

static TITLE: &str = "CRM Data Feeds";

static INSTRUCTIONS: &str = r##"Follow this skill when you write or change an app that runs on its own (CreateWorker, EditWorker, or a code project of kind worker) and its code must add or match CRM contacts or change CRM pipeline entries. These two calls are on the `worker` argument, beside `worker.rows` and `worker.fetch`. They write as the person the run acts for, with that person's permissions, in their team only. Neither ever contacts anyone.

## Declare it

Add to the manifest, and nothing more than the code uses:

- `crmContacts: true` to call `worker.crm.upsertContact`.
- `pipelines: [{pipelineId, fields, create}]` to call `worker.pipeline.upsertEntry`: `fields` names every field the code sets in that pipeline, the key field too (names as ListPipelines shows them); `create: true` only when the code adds entries. Any other pipeline or field is refused, and so is a field that holds sensitive personal data (SSN, date of birth, credit score, bank or card numbers, passwords and the like).

The person allows exactly these contacts, pipelines and fields in the workspace before it runs as them. Changing them needs a new allow.

## Contacts

`worker.crm.upsertContact({email, phone, external, name, doNotContact}, {defaultRegion, create})` returns `{outcome: 'created' | 'matched' | 'review', contactId, reviewId, reason}`.

- It finds the person by `external` (`{source, id}` or a list; `source` is a lower-case slug you pick for each kind of id, such as `los_borrower`), then email, then phone. A phone alone is enough. A phone with no country code is read as a US number unless `defaultRegion` is `CA`; write other countries with `+` and the country code. A phone it cannot read is refused.
- `external` ids must come from a system you trust, such as a signed delivery or an API the app called itself. Never fill `external` from a public form or any other input a stranger can type: whoever controls it controls which contact is matched.
- `'matched'` means one contact for certain. It gains outside ids and a name only when it had none. It never gains a phone or an email this way.
- `'review'` means it changed nothing and left an item for a person: several contacts match, the identifiers point at different contacts, a phone comes with an email its contact does not have, or the call brings a phone or email the matched contact does not hold yet. In that last case (`reason: 'new_phone_or_email_for_contact'`) the answer still carries the matched `contactId`: nothing was attached to them, but use that id to go on, for example to add their pipeline entry. In every other case there is no `contactId`: treat `'review'` as done, and never retry with fewer identifiers to get around it.
- Nobody matching adds a contact, unless `create: false`, which leaves a review item instead.
- `doNotContact: true` marks the person do not contact on every channel, on the email and phone given and on every address the matched contact already has; `{email, sms, call, whatsapp}` does it per channel. It is stored even when the app has used up its changes for the day. If there is no address to mark and no certain match, the call is refused: handle that error, never ignore it. Nothing here lifts a do not contact; `false` over one refuses the call.

## Pipeline entries

`worker.pipeline.upsertEntry(pipelineId, keyField, fields, {create, stages, matchStages, fillIfEmpty, createOnly, append, idempotencyKey})` returns `{outcome: 'created' | 'updated' | 'review', entryId, reviewId, reason, stage, written, repeated}`.

- It changes the one entry whose `keyField` (a text or number field, included in `fields`) holds exactly that value. `fields` is `{fieldName: value}` with the names and text values UpdatePipelineEntries takes: a stage or option by its label, a number, true or false, a date. A null, missing or empty value is left alone; nothing here empties a field. An unknown option label is refused. A value is at most 2,000 characters.
- No entry, or several, leaves a review item and writes nothing, unless `create: {recordId}` names the company or contact a new entry tracks (for a contact pipeline, the `contactId` from `upsertContact`).
- `stages: {order, terminal, anyTime, onBackward}` makes stages forward-only: a move to an earlier stage in `order` is skipped and reported in `stage` (or the call is refused with `onBackward: 'refuse'`), an entry in a `terminal` stage never moves, and an `anyTime` stage may be entered from any stage that is not terminal.
- `matchStages` lists the only stages an entry may be in to count as the match. One that moved on is left alone, so with `create` a new entry is added beside it; a record can hold several entries over time.
- `fillIfEmpty`, `createOnly` and `append` list fields written only while empty, only on a new entry, or added on a new line to a text field.
- The same `idempotencyKey` for a pipeline within seven days writes nothing again and returns the first answer with `repeated: true`. Pass one for anything a sender may repeat.

## Limits

A run makes at most 50 contact and pipeline changes (500 from a schedule, an event or the inbound address) and an app 2,000 a day; each call counts, whatever it decides. Bring a large backlog in over several scheduled runs, and return how far the run got.
"##;

static INTENT: &str = "An app that runs on its own keeps CRM contacts and pipeline entries current \
     through worker.crm.upsertContact and worker.pipeline.upsertEntry, declares exactly the \
     contacts, pipelines and fields it writes, and leaves every uncertain match for a person.";

/// The skill's instructions as a composable prompt section.
pub static PROMPT: StaticPrompt<'static> = StaticPrompt::borrowed(TITLE, INSTRUCTIONS, INTENT);

/// The CRM data feeds system skill.
pub static SKILL: SystemSkill = SystemSkill {
    slug: "crm-data-feeds",
    name: "CRM Data Feeds",
    content: &PROMPT,
};
