import { PasswordInput } from "../../components/ui/Input";
import { SegmentedControl } from "../../components/ui/SegmentedControl";
import { translate } from "../../i18n";
import type { Locale } from "../../lib/theme";

export type InitializationMode = "fresh" | "migrate";

export function InitializationOptions({ locale, value, onChange, disabled }: {
  locale: Locale;
  value: InitializationMode;
  onChange: (mode: InitializationMode) => void;
  disabled?: boolean;
}) {
  return (
    <SegmentedControl<InitializationMode>
      fullWidth
      className="mb-4"
      ariaLabel={translate(locale, "setupMethod")}
      value={value}
      onChange={onChange}
      options={[
        { value: "fresh", label: translate(locale, "setupFresh"), disabled },
        { value: "migrate", label: translate(locale, "entryMigrateExistingData"), disabled },
      ]}
    />
  );
}

export function SetupCodeField({ locale }: { locale: Locale }) {
  return (
    <PasswordInput
      name="setupCode"
      label={translate(locale, "setupCodeLabel")}
      autoComplete="one-time-code"
      required
      hint={
        <>
          {translate(locale, "setupCodeHint")}
          <code className="block select-text break-all">curl -X POST http://127.0.0.1:8787/api/auth/setup/code</code>
        </>
      }
    />
  );
}
