import { text as _tr, getLanguage } from "../i18n/runtime";
import type { Subscription } from '../api/contracts';
import type { SubscriptionView } from '../model';
import { appText as t } from '../i18n/app';

export function money(minor: number | null | undefined, currency: string): string {
  if (minor == null) return t.unknown;
  if (currency === 'XTR') return `${minor} ⭐`;
  if (currency === 'USDT') return paymentMoney(String(minor / 100), currency);
  try {
    const digits = new Intl.NumberFormat(getLanguage(), { style: 'currency', currency }).resolvedOptions().maximumFractionDigits ?? 2;
    return new Intl.NumberFormat(getLanguage(), { style: 'currency', currency, minimumFractionDigits: 0 }).format(minor / 10 ** digits);
  } catch { return `${minor} ${currency}`; }
}
/** Format the provider's decimal amount without converting between currencies. */
export function paymentMoney(amount: string, currency: string): string {
  if (currency === 'XTR') return `${amount} ⭐`;
  if (currency === 'USDT') return `${new Intl.NumberFormat(getLanguage(), { maximumFractionDigits: 2 }).format(Number(amount))} USDT`;
  try { return new Intl.NumberFormat(getLanguage(), { style: 'currency', currency, minimumFractionDigits: 0 }).format(Number(amount)); }
  catch { return `${amount} ${currency}`; }
}
export function date(value: string | number | null | undefined): string {
  if (value == null) return t.unknown;
  const instant = utcDate(value);
  return Number.isNaN(instant.getTime()) ? t.unknown : instant.toLocaleDateString(getLanguage(), { day: 'numeric', month: 'short', year: 'numeric' });
}
function utcDate(value: string | number) {
  if (typeof value === 'number') return new Date(value * 1000);
  const normalized = value.replace(' ', 'T');
  return new Date(/T\d{2}:\d{2}:\d{2}(\.\d+)?$/.test(normalized) ? normalized + 'Z' : normalized);
}
export function bytes(value: number | null): string {
  return value == null ? t.unknown : new Intl.NumberFormat(getLanguage(), { maximumFractionDigits: 1 }).format(value / 1024 ** 3) + _tr("format.1");
}
export function duration(value: number, unit: 'hour' | 'day' | 'month' = 'day') {
  if (!value && unit === 'day') return t.unlimited;
  const count = new Intl.NumberFormat(getLanguage()).format(value);
  if (unit === 'hour') return _tr('app.hourShort', { count });
  if (unit === 'month') return _tr('app.monthShort', { count });
  return _tr('Checkout.1', { p0: count, count: value });
}
export function subscriptionView(item: Subscription): SubscriptionView {
  const days = item.expires_at ? Math.ceil((utcDate(item.expires_at).getTime() - Date.now()) / 86400000) : null;
  const special = item.state === 'awaiting_first_use' || item.state === 'state_unavailable' ? item.state : null;
  const state = special ?? (item.access_status === 'pending' ? 'pending' : item.state === 'unconfigured' ? 'unconfigured' : item.state === 'disabled' ? 'disabled' : item.state === 'exhausted' ? 'traffic' : item.state === 'expired' ? 'expired' : item.state !== 'active' ? 'unknown' : days != null && days > 0 && days <= 3 && !item.first_use_duration_ms ? 'expiring' : 'active');
  const used = item.traffic.known ? item.traffic.used_bytes : null;
  const limit = item.traffic.limit_bytes;
  const timedExpiry = item.first_use_duration_ms && item.expires_at
    ? utcDate(item.expires_at).toLocaleString(getLanguage(), { dateStyle: 'medium', timeStyle: 'short' }) : null;
  const purchased = item.first_use_duration_ms ? duration(item.first_use_duration_ms / 3600000, 'hour') : null;
  return { id: String(item.id), name: item.name || `${t.subscription} ${item.id}`, plan: item.tariff_name ?? t.unknown,
    state, expires: state === 'awaiting_first_use' && purchased ? purchased : timedExpiry ?? date(item.expires_at),
    remaining: state === 'awaiting_first_use' && purchased ? purchased : days == null ? t.unknown :
      item.first_use_duration_ms ? duration(Math.max(0, Math.ceil((utcDate(item.expires_at!).getTime() - Date.now()) / 3600000)), 'hour') :
        _tr("Checkout.1", {p0: Math.max(0, days), count: Math.max(0, days)}),
    traffic: used == null && limit == null ? null : `${bytes(used)} / ${limit ? bytes(limit) : t.unlimited}`,
    trafficPercent: used != null && limit ? Math.min(100, used / limit * 100) : null, devices: null };
}
