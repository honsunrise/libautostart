import { mount, Scroll, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Autostart, type AutostartStatus } from "nsh-autostart";

const ENTRY_ID = "dev.nsh.autostart.example";
const ENTRY_NAME = "NSH Launch-at-Login Example";

function formatError(err: unknown): string {
  if (err && typeof err === "object") {
    const code = "code" in err ? String((err as { code?: unknown }).code ?? "") : "";
    const message = "message" in err ? String((err as { message?: unknown }).message ?? err) : String(err);
    return code ? `[${code}] ${message}` : message;
  }
  return String(err);
}

function ActionButton(props: { label: string; primary?: boolean; onPress: () => void }) {
  const baseClass = props.primary
    ? "rounded-md bg-primary px-4 py-2 active:bg-primary/90"
    : "rounded-md border border-border bg-secondary px-4 py-2";
  const textClass = props.primary ? "text-primary-foreground" : "text-secondary-foreground";
  return (
    <View role="button" onPress={props.onPress} class={baseClass}>
      <Text class={textClass}>{props.label}</Text>
    </View>
  );
}

function App() {
  let initiallyAvailable = false;
  let initError: string | null = null;
  try {
    initiallyAvailable = Autostart.available();
  } catch (err) {
    initError = formatError(err);
  }

  const available = signal(initiallyAvailable);
  const statusLine = signal(
    initError ? `Initialization error: ${initError}` : "Idle — inspect or toggle launch-at-login registration",
  );
  const enabledLine = signal("Autostart: unknown");
  const detailsLine = signal("Entry path: (none)");

  const applyStatus = (info: AutostartStatus, actionLabel: string) => {
    const isEnabled = Autostart.isEnabled(ENTRY_ID);
    available.set(info.supported);
    enabledLine.set(`Autostart: ${info.enabled && isEnabled ? "enabled" : "disabled"}`);
    detailsLine.set(`Scope: ${info.scope} · Entry path: ${info.entryPath ?? "(none)"}`);
    statusLine.set(`${actionLabel} · supported=${String(info.supported)} · enabled=${String(info.enabled)}`);
  };

  const checkStatus = () => {
    try {
      const info = Autostart.status(ENTRY_ID);
      applyStatus(info, "Checked status");
    } catch (err) {
      statusLine.set(`Check failed: ${formatError(err)}`);
    }
  };

  const enableAutostart = () => {
    try {
      const info = Autostart.enable({
        id: ENTRY_ID,
        name: ENTRY_NAME,
        args: ["--minimized"],
        hidden: true,
        comment: "Launch NSH Launch-at-Login Example at user login",
      });
      applyStatus(info, "Enabled autostart");
    } catch (err) {
      statusLine.set(`Enable failed: ${formatError(err)}`);
    }
  };

  const disableAutostart = () => {
    try {
      Autostart.disable(ENTRY_ID);
      const info = Autostart.status(ENTRY_ID);
      applyStatus(info, "Disabled autostart");
    } catch (err) {
      statusLine.set(`Disable failed: ${formatError(err)}`);
    }
  };

  return (
    <Scroll class="flex-1 bg-background">
      <View class="p-6 gap-4">
        <Text class="text-2xl font-semibold text-foreground">Launch-at-Login Manager</Text>
        <Text class="text-sm text-muted-foreground">
          {`Entry ID: ${ENTRY_ID} · Platform available: ${String(available())}`}
        </Text>

        <View class="flex-row flex-wrap gap-3">
          <ActionButton label="Check Status" onPress={checkStatus} />
          <ActionButton label="Enable Autostart" primary onPress={enableAutostart} />
          <ActionButton label="Disable Autostart" onPress={disableAutostart} />
        </View>

        <View class="gap-1 rounded-md border border-border bg-card p-4">
          <Text class="text-base font-semibold text-foreground">{enabledLine()}</Text>
          <Text class="text-sm text-muted-foreground">{statusLine()}</Text>
          <Text class="text-xs text-muted-foreground">{detailsLine()}</Text>
        </View>
      </View>
    </Scroll>
  );
}

mount(() => (
  <Window id="main" title="nsh-autostart Example" width={680} height={460}>
    {App}
  </Window>
));
