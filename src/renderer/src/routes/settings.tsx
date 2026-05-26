import { LockIcon, SettingsIcon } from 'lucide-react'
import { LockConfirmDialog } from '../components/lock-confirm-dialog'
import { Button } from '../components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../components/ui/card'
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldGroup,
  FieldLabel
} from '../components/ui/field'
import { formatDate, lockModeLabel, vaultName } from '../lib/session-utils'
import { useVaultSession } from './session'

export function SettingsPage(): React.JSX.Element {
  const { session } = useVaultSession()

  return (
    <section className="mx-auto flex w-full max-w-4xl flex-col gap-4">
      <div className="flex items-center gap-3">
        <span
          aria-hidden
          className="flex size-10 items-center justify-center rounded-lg bg-primary/10 text-primary"
        >
          <SettingsIcon className="size-6" />
        </span>
        <div className="flex flex-col gap-1">
          <h1 className="text-2xl font-semibold tracking-tight">Vault Settings</h1>
          <p className="text-sm text-muted-foreground">
            Session and lock state for the active vault.
          </p>
        </div>
      </div>
      <div className="grid gap-4 lg:grid-cols-[1fr_18rem]">
        <Card>
          <CardHeader>
            <CardTitle>Vault</CardTitle>
            <CardDescription>Active vault session details.</CardDescription>
          </CardHeader>
          <CardContent>
            <FieldGroup>
              <Field orientation="horizontal">
                <FieldLabel>Name</FieldLabel>
                <FieldContent>
                  <p className="select-text truncate text-sm font-medium">
                    {vaultName(session?.vaultPath)}
                  </p>
                </FieldContent>
              </Field>
              <Field orientation="horizontal">
                <FieldLabel>Location</FieldLabel>
                <FieldContent>
                  <p className="select-text break-all font-mono text-xs">
                    {session?.vaultPath ?? 'No active vault'}
                  </p>
                </FieldContent>
              </Field>
              <Field orientation="horizontal">
                <FieldLabel>Status</FieldLabel>
                <FieldContent>
                  <span className="inline-flex items-center gap-1.5 text-sm font-medium">
                    <span
                      aria-hidden
                      className="size-2 rounded-full bg-secondary shadow-[0_0_0_3px_color-mix(in_srgb,var(--secondary)_22%,transparent)]"
                    />
                    Unlocked
                  </span>
                </FieldContent>
              </Field>
              <Field orientation="horizontal">
                <FieldLabel>Lock mode</FieldLabel>
                <FieldContent>
                  <p className="text-sm">{lockModeLabel(session?.lockMode)}</p>
                </FieldContent>
              </Field>
              <Field orientation="horizontal">
                <FieldLabel>Opened</FieldLabel>
                <FieldContent>
                  <p className="text-sm">{formatDate(session?.openedAt)}</p>
                </FieldContent>
              </Field>
            </FieldGroup>
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>Lock Vault</CardTitle>
            <CardDescription>
              Locks the vault and returns to the splash screen. All loaded images and categories
              will be cleared.
            </CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-3">
            <LockConfirmDialog
              trigger={
                <Button variant="destructive">
                  <LockIcon data-icon="inline-start" />
                  Lock Vault
                </Button>
              }
            />
            <FieldDescription>You can also lock from the sidebar at any time.</FieldDescription>
          </CardContent>
        </Card>
      </div>
    </section>
  )
}
