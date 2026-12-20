import type { Vars } from ".";

type Forms = Partial<Record<Intl.LDMLPluralRule, string>> & { other: string };

/** Texts that change with the number `{n}`, by the rules of `locale`. */
export function plurals(locale: string) {
  const rules = new Intl.PluralRules(locale);
  return (forms: Forms) => (v: Vars) => forms[rules.select(Number(v.n))] ?? forms.other;
}
