import { expect } from "@playwright/test";
import { describe, it } from "@serenity-js/playwright-test";
import { SignIn } from "../screenplay/tasks/Authoring";

describe("Language preference", () => {
  it("switches the open interface, remembers the choice on reload and switches back", async ({ actor, page }) => {
    await actor.attemptsTo(SignIn());
    const openSettings = page.getByTestId("open-settings");
    const dialog = page.getByTestId("settings-dialog");
    const english = dialog.getByRole("button", { name: "English", exact: true });
    const chinese = dialog.getByRole("button", { name: "中文", exact: true });

    await openSettings.click();
    await expect(chinese).toHaveAttribute("aria-pressed", "true");
    await english.click();
    await expect(dialog.getByText("Language", { exact: true })).toBeVisible();
    await expect(page.locator("html")).toHaveAttribute("lang", "en");

    await page.reload();
    await openSettings.click();
    await expect(english).toHaveAttribute("aria-pressed", "true");
    await expect(dialog.getByText("Language", { exact: true })).toBeVisible();

    await chinese.click();
    await expect(chinese).toHaveAttribute("aria-pressed", "true");
    await expect(dialog.getByText("语言", { exact: true })).toBeVisible();
    await expect(page.locator("html")).toHaveAttribute("lang", "zh-CN");
  });
});
