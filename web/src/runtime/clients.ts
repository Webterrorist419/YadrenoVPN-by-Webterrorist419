import { text as _tr } from "../i18n/runtime";
import type { ClientView } from '../model';
export const clients: (ClientView & { install: string; scheme?: (url: string) => string })[] = [
  { id: 'incy', name: 'INCY', platforms: 'Android, iOS, Windows, macOS, Linux, Android TV, Apple TV', get description() { return _tr("clients.2"); }, install: 'https://incy.cc/', scheme: url => 'incy://import/' + url },
];
