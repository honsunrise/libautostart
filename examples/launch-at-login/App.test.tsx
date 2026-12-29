import process from "process";
import { expect, open, test } from "nsh/test";

const hostPlatform =
  process.platform === "macos" || process.platform === "windows" || process.platform === "linux"
    ? process.platform
    : "linux";

test("checks status, enables autostart, and cleanly disables it", async () => {
  const app = await open("./App.tsx", { platform: hostPlatform });

  try {
    await app.press("Check Status");
    await app.waitUntil(() =>
      app.texts().some((line) => line.startsWith("Checked status · supported=true")),
    );

    await app.press("Enable Autostart");
    await app.waitFor("text:Autostart: enabled");
    expect(app.texts().some((line) => line.includes("Enabled autostart · supported=true · enabled=true"))).toBe(
      true,
    );
    expect(app.texts().some((line) => line.includes("Entry path:") && !line.includes("(none)"))).toBe(true);
  } finally {
    await app.press("Disable Autostart");
    await app.waitFor("text:Autostart: disabled");
  }

  expect(app.texts().some((line) => line.includes("Disabled autostart · supported=true · enabled=false"))).toBe(
    true,
  );
});
