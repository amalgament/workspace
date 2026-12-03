import { markdownReplacementUpdate } from '@macro-inc/lexical-core/markdown-loro-snapshot';
import { OpenAPIRoute } from 'chanfana';
import type { Context } from 'hono';
import { z } from 'zod';
import { handleEndpointError } from '../lib/error-handler';
import { standardErrorResponses } from '../lib/schemas';

const markdownReplacementRequest = z.object({
  base: z
    .string()
    .describe("Base64 Loro snapshot of the document's current state"),
  markdown: z.string().describe('The whole new body, as Macro markdown'),
});

export class MarkdownReplacementEndpoint extends OpenAPIRoute {
  schema = {
    summary: "Compute the Loro update that replaces a document's body",
    description:
      'Loads the given snapshot, sets its editor state to the markdown, and returns the Loro update from the snapshot version. The caller commits it to sync-service against the revision it read, so a concurrent edit makes the commit conflict instead of being overwritten.',
    request: {
      body: {
        content: {
          'application/json': {
            schema: markdownReplacementRequest,
          },
        },
      },
    },
    responses: {
      200: {
        description: 'The Loro update',
        content: {
          'application/octet-stream': {
            schema: z.any(),
          },
        },
      },
      ...standardErrorResponses,
    },
  };

  async handle(c: Context) {
    try {
      const { body } = await this.getValidatedData<typeof this.schema>();
      const update = await markdownReplacementUpdate(
        new Uint8Array(Buffer.from(body.base, 'base64')),
        body.markdown
      );
      return c.body(new Uint8Array(update), 200, {
        'Content-Type': 'application/octet-stream',
      });
    } catch (error) {
      return handleEndpointError(error, c);
    }
  }
}
