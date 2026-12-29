// SPDX-License-Identifier: AGPL-3.0-only
import { profiles, activeProfileId, hasPasscode } from '../profiles.js';
import { manageProfilePasscode } from '../ui/passcode.js';

function active() {
  return profiles().find((p) => p.id === activeProfileId());
}

/**
 * Profile settings rows (Login Passcode / 4-digit PIN).
 * Linked Steam Account switching will be added in Part 4 when steamowned.rs is ported.
 */
export function profileRows(setup = false) {
  const p = active();
  const rows = [
    { type: 'action', label: 'Login Passcode', value: hasPasscode(p) ? 'On' : 'Off', run: (el) => manageProfilePasscode(p, el) },
  ];
  if (setup) return [{ type: 'text', key: 'profileName', label: 'Profile Name' }, ...rows];
  return rows;
}
