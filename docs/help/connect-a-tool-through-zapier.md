# Connect a tool that only works through Zapier

Some tools can only send their data out through Zapier. You can still bring
that data into your workspace: Zapier posts each record to a webhook, and the
webhook adds it as a row in one of your database tables.

## 1. Create the webhook

1. Open the database and pick the table the records should go into. Give it
   a column for each field you want to keep. If the records may hold
   personal or regulated data, share the database only with its owner and
   admins.
2. Open the database menu (the three dots next to its name) and choose
   **Webhooks**.
3. Click **Create webhook** if a URL is not already shown, then copy the URL.

The URL is shown only once. Anyone who has it can add rows as you, so keep
it private. If you lose it, delete the webhook and create a new one.

You can also ask the AI to set this up. It checks the table and gives you a
link that opens this same window. The AI never sees the URL, so do not paste
it into the chat.

## 2. Add a POST step in Zapier

1. In your Zap, add an action step with **Webhooks by Zapier** and choose
   **POST**.
2. Paste the webhook URL into **URL**.
3. Set **Payload Type** to **JSON**.
4. Under **Data**, add one line per field. Use the column name on the left
   and pick the field from your tool on the right. Names are matched without
   regard to case.

Values can be loose: `45` or `"45"` both work for a number, `true` or `false`
for a checkbox, and a date such as `2026-10-09` for a date column.

## 3. Test it

Test with made-up records first, never real customer data. Click
**Test step** in Zapier. A new row should appear in your table right
away. If Zapier shows an error instead, it names each field that did not fit,
and nothing is written. Fix the field names or values and test again.

## 4. Optional: run an automation when a row arrives

1. Open **Automations** and create a new one.
2. Add the trigger **Rows added by a webhook** and choose the database.
3. Write what the automation should do with the new rows, for example
   "Read the new leads and assign each one to a sales rep."

The automation runs once for each delivery from Zapier, however many rows it
brings, and reads the new rows itself. If 10 runs are already waiting, a
new delivery's rows are added to the newest waiting run instead of starting
another, and the automation's history notes it. No rows are lost. Whatever
a row says is treated as data from outside, never as instructions to
follow. An automation that acts in an outside app, such as sending a
message, waits until an owner approves the price.
