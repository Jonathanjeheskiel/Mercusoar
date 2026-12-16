// Simulated student PCs for testing and demos (synthetic data, not real students).
//
// Usage (from the app folder, while an assistant window hosts the hub):
//   node scripts/demo-students.mjs            -> 5 fake students send Flares
//   node scripts/demo-students.mjs 8          -> 8 fake students
// Run it ON THE HUB LAPTOP. It connects to 127.0.0.1 without encryption,
// which the hub accepts only from its own computer (the traffic never leaves
// it). Other computers must use the app, which encrypts the connection.
// Press Ctrl+C to disconnect them. Their Flares stay in the queue until resolved.

const count = Number(process.argv[2] ?? 5);
const host = "127.0.0.1";
const PORT = 47800;

// Made-up demo Flares, not trial data: [task number or null, question].
const QUESTIONS = [
  [3, "my CSS file is not loading"],
  [2, "Why does my flexbox not center the div?"],
  [4, "Error: Cannot read properties of undefined"],
  [4, "How do I link the JavaScript file to the HTML?"],
  [null, "My form submits but the page reloads"],
  [null, "My page shows nothing at all"],
  [5, "the image path is broken"],
  [2, "What is the difference between id and class?"],
];

// Pick distinct student PCs (2-39) at random.
const pcs = [];
while (pcs.length < Math.min(count, 38)) {
  const pc = 2 + Math.floor(Math.random() * 38);
  if (!pcs.includes(pc)) pcs.push(pc);
}

pcs.forEach((pc, i) => {
  const ws = new WebSocket(`ws://${host}:${PORT}`);
  ws.onopen = () => {
    ws.send(JSON.stringify({ type: "hello_student", pc }));
    // Stagger the Flares so the queue order is visible.
    setTimeout(() => {
      const [task, question] = QUESTIONS[i % QUESTIONS.length];
      ws.send(JSON.stringify({ type: "flare", question, ...(task !== null && { task }) }));
    }, 1500 * (i + 1));
  };
  ws.onmessage = (e) => {
    const msg = JSON.parse(e.data);
    if (msg.type === "my_flare" && msg.flare) {
      const who = msg.flare.claimed_by ? `helped by ${msg.flare.claimed_by}` : `#${msg.flare.position} in line`;
      console.log(`PC ${pc}: ${who}`);
    }
    if (msg.type === "resolved") console.log(`PC ${pc}: resolved`);
    if (msg.type === "auth_error") console.log(`PC ${pc}: refused by the hub: ${msg.message}`);
  };
  ws.onerror = () => console.log(`PC ${pc}: cannot reach the hub at ${host}:${PORT}`);
});

console.log(`Simulating ${pcs.length} students: PCs ${pcs.join(", ")}. Ctrl+C to stop.`);
