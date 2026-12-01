/** The Agent Room's view switch (v8 `room()`): Live, Story, Crew, Evidence, inside `.roomtop` after the run select. */
import { setRoomView, useUi, type RoomView } from './uiState';

const VIEWS: readonly (readonly [RoomView, string])[] = [
  ['live', 'Live'],
  ['story', 'Story'],
  ['team', 'Crew'],
  ['evidence', 'Evidence'],
];

export function ViewSwitch() {
  const { roomView } = useUi();
  return (
    <div className="seg" role="group" aria-label="View">
      {VIEWS.map(([v, label]) => (
        <button key={v} type="button" data-do="roomView" data-arg={v} aria-pressed={roomView === v} onClick={() => setRoomView(v)}>
          {label}
        </button>
      ))}
    </div>
  );
}
