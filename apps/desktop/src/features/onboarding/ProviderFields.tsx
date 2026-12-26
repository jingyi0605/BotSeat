import { ExternalLink } from "lucide-react";
import { PasswordInput } from "../../components/ui";
import { ProviderLink } from "./ProviderLink";
import type { Offer, Translate } from "./providers";

export function OfferLimits({ offer, t }: { offer: Offer; t: Translate }) {
  return (
    <div className="bs-ai-note">
      <strong className="block mb-1">{offer.model}</strong>
      {t(offer.limits)}{" "}
      <ProviderLink href={offer.url}>
        {t("aiTerms")} <ExternalLink size={12} />
      </ProviderLink>
    </div>
  );
}

export function KeyInput({
  t,
  url,
  value,
  onChange,
  optional,
}: {
  t: Translate;
  url?: string;
  value: string;
  onChange: (value: string) => void;
  optional?: boolean;
}) {
  return (
    <div className="relative">
      <PasswordInput
        autoComplete="off"
        label={t("onbApiKeyLabel") + (optional ? ` · ${t("aiOptional")}` : "")}
        placeholder={t("onbApiKeyPlaceholder")}
        value={value}
        onChange={(e) => onChange(e.target.value)}
      />
      {url && (
        <ProviderLink className="absolute right-0 top-0" href={url}>
          {t("onbGetKey")} <ExternalLink size={12} />
        </ProviderLink>
      )}
    </div>
  );
}
