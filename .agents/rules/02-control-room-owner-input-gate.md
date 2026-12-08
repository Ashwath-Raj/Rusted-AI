---
trigger: model_decision
description: Activates when planning or implementing the RUSTED AI Control Room, dashboard, Leptos views, interaction design, visual design, or UX specification. Requires project-owner input before UX decisions.
---

# Control Room UX — owner-input gate

The Control Room must receive deliberate product-design attention. Do not invent its information architecture, screen layout, visual language, interaction model, navigation, or approval workflow.

When Control Room UX work becomes the next task:

1. Stop before creating `docs/architecture/CONTROL_ROOM_UX_SPEC.md`, mockups, UI components, styles, or screen flows.
2. Tell the project owner that the UX milestone has been reached and ask for their input through a short, structured design interview. Ask one focused question at a time and use their answers to shape the specification.
3. Continue the interview until the owner has approved the key workflows, screens, information hierarchy, visual direction, and interaction expectations.
4. Only then write the UX specification and ask the owner to review it before implementation.
5. Do not treat Leptos/Axum being architecturally selected as permission to invent the UI.

This gate does not block non-UI M5 work such as the workspace broker. Implement that work independently if its dependencies and acceptance criteria are satisfied. Do not begin Control Room UI implementation before the owner approves the UX specification.
