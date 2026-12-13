# image-common

A picture sent as a file (`x-kind: file:NAME.png|jpg|jpeg|webp|gif`), the bytes as the body, at most 25 MB.

How it is shown:

- In the message list: scaled down to fit the card (at most 220 px high), never up.
- Opened: as large as the viewer allows (a small one at most 2x its own size), centred; it never crops.
- Zoom and pan, up to 12x: pinch, a double tap (2.5x there, again back to fit), the wheel (about the pointer), drag
  to pan; ZOOM +, FIT, ZOOM - on the viewer's south arm; keys `+` `-` `0` and the arrows.
- *(planned, not drawn yet)* A name ending `.expand.png` (any of the formats) asks to fill the viewer's width instead
  (a wide chart, a panorama), scrolling down when it is taller than the viewer.

The person can OPEN it in another app, SAVE it (the desktop: Downloads, a taken name numbered before its extension,
`chart (1).png`; the phone: its picker), SHARE it (the phone's share sheet), COPY the picture onto the clipboard and
FORWARD it. Animated GIFs show their first frame.
