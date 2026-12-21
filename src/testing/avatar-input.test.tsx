import { expect, test } from 'nsh/test';
import { accumulateWheel, heldToHover } from '../components/avatar-input';

test('trackpad wheel points accumulate into one notch', () => {
  let pending = 0;
  let notches = 0;
  for (const y of [15, 15, 15, 15]) {
    const result = accumulateWheel(pending, { y, deltaMode: 'points' });
    pending = result.pending;
    notches += result.notches;
  }
  expect(notches).toBe(1);
  expect(pending).toBe(15);
});

test('wheel lines pass straight through and reversing resets the accumulator', () => {
  expect(accumulateWheel(0, { y: 1, deltaMode: 'lines' })).toEqual({ pending: 0, notches: 1 });
  expect(accumulateWheel(0, { y: -3, deltaMode: 'lines' })).toEqual({ pending: 0, notches: -1 });
  expect(accumulateWheel(30, { y: -10, deltaMode: 'points' })).toEqual({ pending: -10, notches: 0 });
});

test('a half-second hold releases gaze instead of poking', () => {
  expect(heldToHover(null, 300)).toBe(false);
  expect(heldToHover(1000, 1249)).toBe(false);
  expect(heldToHover(1000, 1250)).toBe(true);
});
