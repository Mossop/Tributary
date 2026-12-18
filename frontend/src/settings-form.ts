import type {
  Account,
  Field,
  Source,
  SourceSettings,
  SourceType,
} from "./api.ts";

/** The most days a default due date can be, as the server allows. */
const MAX_DUE_DAYS = 365;

/** Derives a URL name from a context name, e.g. "Side Projects" → "side-projects". */
export function slugify(name: string): string {
  return name
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[̀-ͯ]/g, "")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

/** The values edited in the source form. */
export interface SourceFormValues {
  name: string;
  /** The id of the context the source is shown in; blank if none is
   * chosen. */
  context: string;
  /** Type specific settings by field key, as entered: booleans for
   * checkboxes, else strings. */
  fields: Record<string, string | boolean>;
  /** What the default due date counts from, one of the type's `due_from`
   * values; blank for no default due date. */
  dueFrom: string;
  /** Days for the default due date, as entered. */
  dueDays: string;
  businessDays: boolean;
}

/** Initial form values for a new source, or for editing an existing one. */
export function initialValues(
  source: Source | null,
  defaultContext: string | null,
): SourceFormValues {
  if (!source) {
    return {
      name: "",
      context: defaultContext ?? "",
      fields: {},
      dueDays: "",
      businessDays: false,
      dueFrom: "",
    };
  }
  let fields: Record<string, string | boolean> = {};
  for (let [key, value] of Object.entries(source.config)) {
    fields[key] =
      typeof value == "boolean" ? value : value == null ? "" : String(value);
  }
  return {
    name: source.name,
    context: source.context,
    fields,
    dueDays: source.default_due ? String(source.default_due.days) : "",
    businessDays: source.default_due?.business_days ?? false,
    dueFrom: source.default_due?.from ?? "",
  };
}

/** Whether `field` is shown given the values entered. */
export function isShown(field: Field, values: SourceFormValues): boolean {
  let when = field.shown_when;
  return when == null || values.fields[when.field] == when.value;
}

/**
 * Builds the settings to send to the server. Empty optional fields and
 * fields that aren't shown are omitted, and so are empty secrets so that
 * the saved value is kept. Checkboxes are sent as booleans. Types whose
 * sources only give events get no default due date.
 */
export function sourceSettings(
  type: SourceType,
  values: SourceFormValues,
  creating: boolean,
): SourceSettings {
  let config: Record<string, unknown> = {};
  for (let field of type.fields.filter((f) => isShown(f, values))) {
    if (field.kind == "checkbox") {
      config[field.key] = values.fields[field.key] === true;
      continue;
    }
    let value = String(values.fields[field.key] ?? "").trim();
    if (value != "") {
      config[field.key] = value;
    }
  }
  let settings: SourceSettings = {
    name: values.name.trim(),
    context: values.context,
    config,
  };
  if (creating) {
    settings.type = type.id;
  }
  if (type.events_only || type.jobs_only) {
    return settings;
  }
  // Anything that isn't a whole number in the allowed range (including
  // nothing) is sent as 0 so the server explains the range. The server
  // rejects a negative number before reading it, without saying why.
  let days = values.dueDays.trim();
  let parsed = days == "" ? 0 : Number(days);
  let inRange =
    Number.isInteger(parsed) && parsed >= 1 && parsed <= MAX_DUE_DAYS;
  settings.default_due =
    values.dueFrom == ""
      ? null
      : {
          days: inRange ? parsed : 0,
          business_days: values.businessDays,
          from: values.dueFrom,
        };
  return settings;
}

/** The sources configured to use an account. */
export function sourcesUsing(
  account: Account,
  sources: Source[],
  types: SourceType[],
): Source[] {
  return sources.filter((source) => {
    let type = types.find((t) => t.id == source.type);
    return type?.fields.some(
      (f) => f.kind == "account" && source.config[f.key] == account.id,
    );
  });
}

/** `sources` in the order settings lists them: by their type's name, then
 * by their own. */
export function sortSources(sources: Source[], types: SourceType[]): Source[] {
  let typeName = (source: Source) =>
    types.find((t) => t.id == source.type)?.name ?? source.type;
  return [...sources].sort(
    (a, b) =>
      typeName(a).localeCompare(typeName(b)) || a.name.localeCompare(b.name),
  );
}

/** The account a source is configured to use, if any: its first, which is
 * the one it's listed with. */
export function sourceAccount(
  source: Source,
  types: SourceType[],
  accounts: Account[],
): Account | null {
  let type = types.find((t) => t.id == source.type);
  let field = type?.fields.find((f) => f.kind == "account");
  if (!field) {
    return null;
  }
  return accounts.find((a) => a.id == source.config[field.key]) ?? null;
}

/** Every account a source is configured to use: a type can have more than
 * one account field (Bugzilla's has a Phabricator account too). */
export function sourceAccounts(
  source: Source,
  types: SourceType[],
  accounts: Account[],
): Account[] {
  let type = types.find((t) => t.id == source.type);
  let values = initialValues(source, null);
  let fields = (type?.fields ?? []).filter(
    (f) => f.kind == "account" && isShown(f, values),
  );
  return accounts.filter((a) =>
    fields.some((f) => source.config[f.key] == a.id),
  );
}

/** Whether an account must be connected again. */
export function needsReconnecting(account: Account): boolean {
  return account.revoked || account.missing_scopes;
}

/** Whether an account one of `sources` uses must be connected again. */
export function sourcesNeedReconnecting(
  sources: Source[],
  types: SourceType[],
  accounts: Account[],
): boolean {
  return sources.some((source) =>
    sourceAccounts(source, types, accounts).some(needsReconnecting),
  );
}

/** Whether one of `sources` couldn't update for a reason fixed on its
 * context's tab: one whose account needs reconnecting is fixed on the
 * Accounts tab instead. */
export function sourcesNeedFixing(
  sources: Source[],
  types: SourceType[],
  accounts: Account[],
): boolean {
  return sources.some(
    (source) =>
      source.status.last_error &&
      !sourcesNeedReconnecting([source], types, accounts),
  );
}

/** Whether one of `sources` left out some results, with a warning saying
 * why, and isn't failing (when the warning is from an older fetch). */
export function sourcesLeftOutResults(sources: Source[]): boolean {
  return sources.some(
    (source) => source.status.warning && !source.status.last_error,
  );
}

/** The accounts that can be chosen for an account field. */
export function accountsFor(
  provider: string | null,
  accounts: Account[],
): Account[] {
  return accounts.filter((a) => a.provider == provider);
}

/** The provider of an account `type` needs but none of `accounts` is for,
 * if any, so one can be added before the source. */
export function missingAccount(
  type: SourceType,
  accounts: Account[],
): string | null {
  for (let field of type.fields) {
    if (
      field.kind == "account" &&
      field.required &&
      field.provider &&
      accountsFor(field.provider, accounts).length == 0
    ) {
      return field.provider;
    }
  }
  return null;
}

/** `values` without what's entered in `type`'s secret fields, for keeping
 * somewhere secrets shouldn't go. */
export function withoutSecrets(
  type: SourceType,
  values: SourceFormValues,
): SourceFormValues {
  let fields = { ...values.fields };
  for (let field of type.fields) {
    if (field.kind == "secret") {
      delete fields[field.key];
    }
  }
  return { ...values, fields };
}

/** Chooses the account for empty required account fields when there is
 * only one to choose from. */
export function defaultAccounts(
  type: SourceType,
  values: SourceFormValues,
  accounts: Account[],
): SourceFormValues {
  let fields = { ...values.fields };
  for (let field of type.fields) {
    let choices = accountsFor(field.provider, accounts);
    if (
      field.kind == "account" &&
      field.required &&
      !fields[field.key] &&
      choices.length == 1
    ) {
      fields[field.key] = choices[0].id;
    }
  }
  return { ...values, fields };
}

/** The error the server reports in the settings URL after connecting an
 * account failed, e.g. `?error=Access+denied`. */
export function connectError(search: string): string | null {
  return new URLSearchParams(search).get("error");
}

/** The id of the account the server reports in the settings URL after
 * connecting one, e.g. `?account=a1`. */
export function connectedAccount(search: string): string | null {
  return new URLSearchParams(search).get("account");
}
