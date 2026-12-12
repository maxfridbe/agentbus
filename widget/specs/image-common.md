# image-common

A picture sent as a file (`x-kind: file:NAME.png|jpg|jpeg|webp|gif`), the bytes as the body, at most 25 MB.

How it is shown:

- In the message list: scaled down to fit the card (at most 220 px high), never up.
- Opened: as large as the viewer allows, up to 2x its own size, centred; it shrinks to fit and never crops.
- *(planned, not drawn yet)* A name ending `.expand.png` (any of the formats) asks to fill the viewer's width instead
  (a wide chart, a panorama), scrolling down when it is taller than the viewer.

The person can SAVE, SHARE (phone), COPY (the picture onto the clipboard) and FORWARD it. Animated GIFs show their
first frame.
