---
name: control-room-ux-intake
description: Starts the RUSTED AI Control Room UX milestone by interviewing the project owner and turning approved answers into a UX specification; never designs screens before owner input.
---

# Control Room UX owner interview

This skill is intentionally deferred until Control Room UX becomes the next active milestone. It is not part of M0 and must not be invoked early to generate speculative UI.

Before creating `docs/architecture/CONTROL_ROOM_UX_SPEC.md`, UI mockups, screen layouts, styles, components, or interaction code:

1. Tell the owner that the Control Room UX milestone has been reached.
2. Ask one focused question at a time. Do not dump a long questionnaire.
3. Establish primary operator workflows, task visibility needs, screen hierarchy, live desktop/screenshot viewing, approval/rejection interactions, logs, keyboard/accessibility expectations, responsive behavior, visual direction, and acceptable density.
4. Show a concise synthesis and ask the owner to correct/approve it.
5. Only after approval, write the UX specification with user journeys, screen inventory, component/state requirements, responsive rules, and acceptance criteria.
6. Ask the owner to review the specification before implementing UI.

Do not assume a generic admin dashboard is acceptable. Do not let Leptos/Axum framework selection determine product design. The workspace broker is independent and may proceed without Control Room UX approval.
