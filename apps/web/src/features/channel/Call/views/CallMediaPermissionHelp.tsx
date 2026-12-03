import { t } from '@app/lib/i18n';
import { fireAndForget } from '@core/util/fireAndForget';
import { Popover } from '@kobalte/core/popover';
import { Button } from '@ui';
import type { createCallMediaPermissionHelp } from '../primitives/create-call-media-permission-help';

function permissionInstructions() {
  const agent = navigator.userAgent;
  if (/Firefox\//.test(agent)) return t('calls.permissionHelpFirefox');
  if (/Edg\//.test(agent)) return t('calls.permissionHelpEdge');
  if (/Chrome\//.test(agent)) return t('calls.permissionHelpChrome');
  if (/Safari\//.test(agent)) return t('calls.permissionHelpSafari');
  return t('calls.permissionHelpOther');
}

export function CallMediaPermissionHelp(props: {
  controller: ReturnType<typeof createCallMediaPermissionHelp>;
}) {
  const control = props.controller;
  let restoreFocusOnClose = true;
  const title = () =>
    control.help()?.device === 'camera'
      ? t('calls.enableCamera')
      : t('calls.enableMicrophone');
  return (
    <Popover
      open={!!control.help()}
      onOpenChange={(open) => {
        if (!open) control.close();
      }}
      placement="top"
      gutter={8}
      getAnchorRect={() => control.help()?.anchor?.getBoundingClientRect()}
    >
      <Popover.Portal
        mount={
          control.help()?.anchor?.closest<HTMLElement>('.portal-scope') ??
          undefined
        }
      >
        <Popover.Content
          class="menu-surface z-modal w-72 max-w-[calc(100vw-2rem)] rounded-xl p-4 outline-none"
          aria-label={title()}
          onOpenAutoFocus={() => {
            restoreFocusOnClose = true;
          }}
          onInteractOutside={() => {
            restoreFocusOnClose = false;
          }}
          onCloseAutoFocus={(event) => {
            event.preventDefault();
            if (restoreFocusOnClose) control.restoreFocus();
          }}
        >
          <Popover.Title class="text-sm font-semibold">{title()}</Popover.Title>
          <Popover.Description class="mt-2 text-sm text-ink-muted">
            {permissionInstructions()}
          </Popover.Description>
          <div class="mt-3 flex flex-wrap gap-2">
            <Button
              size="sm"
              variant="primary"
              disabled={control.pending()}
              onClick={() => {
                const current = control.help();
                if (current)
                  fireAndForget(
                    control.request(current.device, true),
                    'call-media-permission'
                  );
              }}
            >
              {t('calls.tryAgain')}
            </Button>
            <Popover.CloseButton
              as={Button}
              size="sm"
              variant="ghost"
              aria-label={t('calls.cancelPermissionHelp')}
            >
              {t('calls.cancelPermissionHelp')}
            </Popover.CloseButton>
          </div>
        </Popover.Content>
      </Popover.Portal>
    </Popover>
  );
}
