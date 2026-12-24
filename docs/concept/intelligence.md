Founding concept, chapter 02 "AI in the operating system", as English reference: it states the vision (target); where they differ, docs/architecture.md and docs/design.md state what is binding for the implementation.

# Intelligence

## 0. Status of the statements

- The whole chapter is a **proposal**. The source words it as a recommendation ("I would ...") and marks nothing as fixed or decided. Unmarked statements below have status proposal.
- Strength follows the source: **must** / **must not** = stated as mandatory within the proposal; **should** = recommended; **could** / **possible** = option or example.
- The Intelligence Plane is a supplementary architecture proposal. It was derived from the greenfield goal and the intended hardware, without the full wording of the earlier architecture answer at hand.
- **Open, to be investigated separately**: in particular the concrete feasibility of the GPU backends and their drivers.

## 1. Core position

- AI is native, system-wide infrastructure and an additional abstraction layer of the OS; not primarily an application, chatbot or retrofitted assistant.
- Greenfield without compatibility constraints: design the architecture from the start so that both humans and AI systems can interact with the OS and its applications.
- The OS **must** be fully functional without AI. AI extends functionality; it must not be a prerequisite for basic operation.
- Build an AI-native, not an AI-dependent OS: lowest level deterministic, efficient, secure; middle level semantic and adaptive; top level intelligent and agentic behaviour.
- Do not make a large LLM the actual operating system. AI models are expected to change much faster than the fundamental OS architecture, which should stay as independent of them as possible.
- AI is neither just an additional application nor a replacement for conventional software.

Fundamental paradigms (three, plus an equally important counter-principle):

| Paradigm | Meaning |
|---|---|
| **Intelligence is a system resource** | Inference capacity, models and their execution are managed system resources, like CPU time, memory and I/O. |
| **Everything has semantics** | System objects and application content can carry machine-understandable meanings and relations besides technical properties. |
| **Everything actionable has a capability** | Actions of the OS and its applications are executable through typed, explicitly authorized interfaces, also by agents. |
| **Intelligence is not authority** (counter-principle) | An AI may propose decisions and execute delegated tasks, but must not determine which permissions it holds. |

## 2. Position in the OS architecture

- A dedicated **Intelligence Plane** runs horizontally through the whole userspace architecture and is not part of the privileged kernel.
- It is a collection of isolated system services with standardized interfaces, not a monolithic application.

| Layer (top to bottom) | Contents |
|---|---|
| User | Mouse, keyboard, speech, gestures |
| Desktop & applications | Desktop shell, native apps, user agents |
| Intelligence Plane | See next table |
| Native system services | Object Store, Event System, Capabilities, Transactions, Media Services, Compute Services |
| Kernel | Scheduling, memory, IPC, isolation, drivers |
| Hardware | CPU, iGPU, dGPU, NPU (optional future extension; the architecture does not presuppose it) |

| Intelligence Plane service | Responsibility |
|---|---|
| Agent Runtime | Planning and execution |
| Semantic Engine | Knowledge and context |
| Model Runtime | Neural networks and LLMs |
| Media Intelligence | Audio, image and video |
| Model Router | Local and external models |
| Personalization | User-specific learning |

## 3. Classes of AI

- Do not try to solve every task with LLMs. The OS should support a spectrum of model architectures.
- Support classical statistical models, decision trees, optimization algorithms and rule-based methods on equal terms.
- A large part of useful AI functionality could come from very small models that the user does not consciously perceive as AI.

| Model architecture | Possible uses in the OS |
|---|---|
| MLP | Classification, resource forecasts, adaptive system parameters |
| CNN | Image recognition, image enhancement, visual classification |
| Autoencoder | Anomaly detection, feature extraction |
| RNN, GRU, LSTM | Time series, sensor data, time-dependent forecasts |
| Small transformers | Text classification, autocompletion, extraction |
| Embedding models | Semantic search, similarity, knowledge organization |
| Audio models | Speech recognition, noise suppression, speech synthesis |
| Vision models | OCR, object recognition, image understanding |
| Local LLMs | Planning, user assistance, text processing |
| Multimodal LLMs | Joint understanding of text, image, audio and video |
| Diffusion and flow models | Image, audio and video generation |
| Cloud LLMs | Complex analysis, coding, research, extensive agent tasks |

## 4. Small neural networks for system optimization

Small specialized networks, especially MLPs, could be used in many places:

| System area | Possible AI function |
|---|---|
| CPU scheduling | Forecast of CPU bursts and load trend |
| Energy management | Prediction of future power demand |
| Memory management | Prediction of future memory accesses |
| Caching | Forecast of objects likely to be needed again |
| Storage | Adaptive read-ahead strategies |
| GPU scheduling | Forecast of render and inference load |
| Network | Classification of data streams, load forecast |
| Thermal management | Prediction of temperature trend |
| IT security | Detection of unusual behaviour patterns |
| Desktop | Forecast of applications likely to be needed |
| Input processing | Adaptive filtering and typo detection |
| Maintenance | Detection of emerging hardware problems |

- Example: an MLP for load forecasting could run cyclically and supply forecasts that the scheduler uses to optimize its decisions. Schematic: inputs CPU load, run queue, IPC, cache misses, temperature; two hidden layers (4 and 3 neurons); outputs load forecast, power demand.
- Separate **Predictive Intelligence** from **deterministic system control**: the network supplies estimates; the actual scheduler keeps applying deterministic rules, priorities and guaranteed resource limits.
- Goal: adaptive optimization without making stability, real-time behaviour or security depend on the correctness of a neural network.

## 5. Native AI compute runtime

- The OS should have its own cross-hardware inference API, analogous to a native graphics or audio API.
- Applications should not each have to bring their own AI runtimes, GPU libraries and copies of the same models.

| Layer (top to bottom) | Contents |
|---|---|
| Consumers | Applications, system services, agents |
| Native AI Compute API | Tensors, graphs, models, streaming, inference |
| AI Resource Manager | Scheduling, model cache, priorities, memory budgets, hardware selection |
| Backends | CPU: SIMD and multithreading; Intel: integrated graphics; AMD: iGPU and RDNA; NVIDIA: Turing and newer |

- The runtime should support, among others: shared model weights, isolated inference contexts, quantization, asynchronous execution, zero-copy data transfers, hardware fallbacks, distribution of models across compute units.
- Treat iGPU and dGPU as simultaneously usable compute resources, not as competing alternatives (particularly important given the chosen hardware).

Example load distribution:

| Compute unit | Task |
|---|---|
| CPU | Small MLPs, classification, system forecasts |
| iGPU | Speech recognition, embeddings, OCR |
| dGPU | 3D rendering, large LLMs, image generation |
| NPU, if present | Energy-efficient, continuous inference |
| Cloud | Particularly compute-intensive or complex tasks |

- Actual assignment is dynamic, by latency, memory demand, energy consumption, available operators and current utilization.
- Assignment **must** in particular prevent LLM inference from blocking the desktop or a running game.

## 6. Semantic Engine

- Rated one of the most significant architectural innovations of the concept.
- Allow several description levels for every suitable system object:

| Level | Example: a photo |
|---|---|
| Identity | Unique object ID |
| Physical | Binary data, size, storage location |
| Structural | Resolution, colour space, format |
| Metadata | Capture time, camera, GPS |
| Semantic | Landscape, aircraft, sunset |
| Relational | Belongs to a trip, project or event |
| Vector | Embeddings for similarity search |
| Functional | Viewable, editable, convertible |

- Result: a **system-wide semantic graph** in addition to classic data organization, spanning applications. Example: project "aircraft construction" linked to documents (specifications), people (staff), appointments (milestones), CAD models (parts), e-mails (correspondence), images (prototypes), tasks (open work), source code (simulation).
- Information could be produced by applications, the user or specialized AI models.
- Example query: "Show me all technical documents, CAD models and e-mails that relate to the change of the wing design." Relevant content could be found across different formats, source applications and storage locations.
- Semantic information should be marked as such. A relation presumed by AI is not equivalent to one explicitly defined by the user.
- The graph should store provenance, model version, currency (freshness) and, where applicable, confidence.
- Embeddings and derived information **must** be subject to the same access restrictions as their source data.

## 7. Agentic OS architecture

- Agents are a **native class of executable system entities**, like processes, threads and services, but at a higher level of abstraction.
- An agent has: identity, task, context, persistent state, access to models, defined permissions, resource budget.
- An agent need not use an LLM; it could use a classic state machine, an optimization algorithm or a small neural network for decisions.

| Agent class | Function |
|---|---|
| System Agent | Optimization, diagnosis, system administration |
| Maintenance Agent | Updates, backups, error analysis |
| Security Agent | Anomaly detection, security analysis |
| Personal Agent | Supporting the user |
| Application Agent | Specialized tasks within an application |
| Project Agent | Longer-term project-related tasks |
| Task Agent | Temporary execution of one concrete task |
| Collaborative Agent | Cooperation of several specialized agents |

Execution model, in order:

| # | Stage | Content |
|---|---|---|
| 1 | Intent | Goal of the user or authorized system task |
| 2 | Context | Data, knowledge and system state approved for access |
| 3 | Planning | Creation of a structured execution plan |
| 4 | Policy & Capability Check | Deterministic check of permissions and limits |
| 5 | Execution | Execution of typed system and application actions |
| 6 | Verification | Check of results, replanning if necessary |
| 7 | Commit / Rollback | Applying or reverting supported changes |

- Agents should be able to subscribe to events without permanently running an LLM. Possible activation: file change, hardware anomaly, incoming document, elapsed time interval.
- Both interactive agents and agents working continuously in the background are thereby possible.

## 8. Agent-native applications

- Rated possibly the greatest advantage over today's operating systems and their AI integration.
- **The GUI is only one possible representation of an application function, not its actual interface.**
- Conventional path (today's computer-use agents, often): AI agent -> screenshot analysis -> mouse and keyboard -> GUI -> application logic.
- Agent-native path: human -> GUI and agent -> Agent API; both -> typed actions -> application logic.
- A native application provides its functions to the OS through a standardized, self-describing interface.
- Each action describes: input parameters, return values, required permissions, side effects, possible errors and, where applicable, its reversibility.
- Example actions an image editor could register:

```
Image.Open
Image.Crop
Image.Rotate
Image.RemoveBackground
Image.AdjustExposure
Image.ChangeColorSpace
Image.Upscale
Image.Export
```

- Example task: "Remove the background from all product photos, scale them to 2048 pixels and export them as WebP." The agent executes the actions directly; the application need not even be opened visibly.
- Extend the concept to complex applications such as CAD, spreadsheets, video editing and development environments.
- The OS SDK should support developers in this from the start. Ideally the developer implements an action once and thereby provides it equally to GUI, automation, command line and AI agents.

## 9. Local LLMs and model management

- No single built-in LLM; instead a system-wide **Model Management System** managing several models at the same time.

Illustrative size classes (not a standardized classification, no guaranteed model performance):

| Class | Parameters | Use |
|---|---|---|
| Micro Language Models | 100 million - 1 billion | Classification, command interpretation, simple extraction, autocompletion |
| Small Language Models | 1-4 billion | Fast local assistance, document processing, simple agents |
| Medium Language Models | 7-14 billion | General assistance, programming, planning, more complex tasks |
| Large Language Models | 30-70+ billion | Demanding local tasks on correspondingly powerful hardware |

- A Model Router decides which model suits a task.
  - "Open the most recently edited document" needs no large LLM; an intent classifier plus the Semantic Engine may suffice.
  - A comprehensive analysis of a technical project could select a much more capable model.
- All applications benefit from jointly loaded models: weights can be held in RAM or VRAM; individual contexts and KV caches stay separate.
- The OS manages model formats, versions, hardware requirements, quantization variants, model provenance and resource consumption.

## 10. Optional cloud LLMs and external agents

- Integrate cloud LLMs and external agent services (such as ChatGPT, Claude, Codex) through a uniform provider interface.
- Intelligence should be replaceable; data, permissions, actions and tasks stay under the control of the local OS.
- Flow: application / user / agent -> Model Router -> Local AI or Cloud Gateway.

| Component | Role |
|---|---|
| Model Router | Selects by complexity, privacy, cost, latency, capabilities |
| Local AI | On-device inference, local models |
| Cloud Gateway | Approval of outgoing data and filtering; providers: OpenAI, Anthropic, others |

- The user could define system-wide, per project or per task whether external models are permitted.

| Operating mode | Behaviour |
|---|---|
| Offline | Local models only |
| Local First | Local models preferred |
| Hybrid | Automatic selection among permitted providers |
| Cloud First | Cloud preferred, local as alternative |
| Manual | Explicit model selection by the user |

- Keep the OS's semantic knowledge base local as a matter of principle.
- A cloud model receives only context that is both required for the respective task and approved for release.
- Consequence: the user can switch AI providers without migrating the personal knowledge system.

## 11. AI in the audio, graphics and video pipeline

Integrate AI much more deeply here than a classic desktop assistant could.

### Audio

- Neural audio processing could be a native part of the audio graph. Applications and virtual audio devices can use AI processing nodes just like equalizers, filters and mixers.
- Example chain: microphone -> beamforming (if supported) -> neural noise suppression -> echo cancellation -> speech enhancement -> audio routing / application.
- Further possible native functions: source separation, automatic transcription, speech translation, speech synthesis, spatial audio, audio restoration, intelligent dynamics processing.
- Decisive: processing is available system-wide; not every video-conferencing or recording application has to implement it separately.

### Graphics and visualization

- AI models could run as additional operations within the graphics and compute graph.
- Define a hardware-independent interface that permits both generic models and vendor-specific optimized implementations.

| Function | Use |
|---|---|
| Super Resolution | Scaling of low-resolution content |
| Neural Denoising | Rendering and ray tracing |
| Frame Generation | Optional intermediate frame computation |
| Neural Reconstruction | Reconstruction of image information |
| Segmentation | Separation of objects and background |
| OCR | Recognition and extraction of text |
| Image Generation | Creation and editing of images |
| 3D Reconstruction | Reconstruction of spatial geometry |

### Video

| Function | Content |
|---|---|
| Segmentation | Background removal and object masks |
| Motion Tracking | Object, motion and pose recognition |
| Restoration | Denoising, sharpening and upscaling |
| Video understanding | Transcription and semantic scene search |

- Also possible: automatic subtitling, translation, gaze correction, intelligent camera guidance, frame interpolation, generation of video content.
- A shared Media Graph could transport data between video decoder, AI models, compositor, encoder and applications, as far as possible without unnecessary copies between CPU and GPU memory.
- Time-critical audio, video and rendering pipelines **must** be prioritized over large generative models.
- If an inference deadline cannot be met, a defined fallback should take effect.

## 12. Personal context service

- Provide a personal context service that goes well beyond a chatbot's conversation history. It could manage:

| Context | Content |
|---|---|
| User Context | Preferences, language, way of working |
| Workspace Context | Active applications and workspaces |
| Project Context | Projects, goals, documents and relations |
| Task Context | Current tasks and intermediate results |
| Temporal Context | Temporal relations and events |
| Knowledge Context | User-related and domain knowledge |
| Interaction Context | Current interactions with the system |

- The assistant thereby works across applications and is not limited to a chat window.
- Example: an agent could recognize that the user is working on a technical design, find the associated specifications, perform calculations, research relevant standards, prepare CAD operations and update the documentation.

Interaction / autonomy levels:

| Level | Interaction |
|---|---|
| 0 | Invisible background optimization |
| 1 | Context-related suggestions |
| 2 | Interactive support |
| 3 | Execution of explicit user instructions |
| 4 | Independent processing of delegated tasks |
| 5 | Continuously autonomous work within defined limits |

- The user decides which autonomy level is permitted in which context.
- The context service should not be an unrestricted surveillance system. Permanent recording of screen, keyboard input or microphone is neither necessary nor sensible as a default setting.
- Native, structured application events are in many cases much more efficient and privacy-friendly.

## 13. Local and continuous learning

- Design the OS so that it can keep adapting to user and hardware after installation.

| Method | Use |
|---|---|
| Online Learning | Adaptation of small forecasting models |
| Contextual Bandits | Selection of suitable optimization strategies |
| Reinforcement Learning | Controlled system optimization |
| Fine-Tuning | Specialization in particular tasks |
| LoRA / Adapter | Efficient adaptation of larger models |
| RAG | Integration of user-specific knowledge |
| Experience Memory | Reuse of successful agent strategies |
| Preference Learning | Learning individual user preferences |

- Smaller MLPs in particular could be trained locally to fit the actual hardware configuration and specific usage behaviour. Example: a gaming machine develops different optimization profiles than a CAD workstation or a software development machine.
- Distinguish short-term context, persistent knowledge, learned preferences and actual change of model weights. Not every new piece of information justifies retraining.
- Adaptive system models should be versioned, evaluable and resettable to earlier states.
- A model that degrades system performance **must not** continue learning uncontrolled.

## 14. Security of an AI-native architecture

Trust boundaries:

| Component | Trust position |
|---|---|
| Kernel | Privileged trust base |
| Capability Manager | Authorization |
| Policy Engine | Deterministic rule checking |
| Transaction Manager | Controlled state changes |
| Agent Runtime | Isolated task execution |
| AI model | Untrusted decision proposal |
| External content | Untrusted data |
| Cloud model | External, unprivileged intelligence |

- An agent should hold a narrowly limited mandate, not blanket write access to all user objects. Example:

```yaml
agent: DocumentOrganizer
scope:
  project: Engineering
permissions:
  - object.read
  - object.classify
  - metadata.write
  - object.move
constraints:
  delete: false
  network: false
  cloud_inference: false
  max_runtime: 300s
  reversible_changes: required
```

- Mandates could be time-limited, revocable and further delegable. A delegation **must never** extend the original scope of permissions.
- Prompt injection: when an agent analyses a PDF, web page or e-mail, text contained in it **must not** create any additional authorization.
- Separation of data, instructions and permissions **must** therefore happen at architecture level, not merely be enforced by an LLM system prompt.
- Undo, snapshots, transactions, audit logs, preview and dry run should be native OS functions.
- Irreversible actions, such as sending information to external systems, require separate treatment.

## 15. Additional fundamental OS paradigms

To be considered already when defining the fundamental architecture:

| Paradigm | Meaning |
|---|---|
| **Everything has semantics** | Data can have machine-understandable meaning. |
| **Everything actionable is an API** | Actions are executable independently of the GUI. |
| **Everything is observable** | System states and events approved for access can be captured in structured form. |
| **Intelligence is a resource** | AI models and inference capacity are managed system-wide. |
| **Intent is a first-class object** | Goals can be represented just like concrete commands. |
| **Agents are first-class citizens** | Agents have native identities and life cycles. |
| **Context is a system service** | Context is available to authorized applications and agents. |
| **Intelligence is replaceable** | Models and providers are exchangeable. |
| **Intelligence is not authority** | AI cannot create permissions of its own. |
| **Reversible by design** | State changes are reversible where possible. |
| **Learning is continuous** | System components can adapt in a controlled way. |
| **Deterministic foundation, adaptive intelligence** | A deterministic foundation carries probabilistic intelligence. |

## 16. Development priority

Not all functions have to be implemented from the start. Some must be provided for in the architecture from the start because they would be hard to retrofit.

| Order | Stage | Content |
|---|---|---|
| 01 | Architectural foundation | Capability system, typed actions, object identities, metadata, event system, transactions, hardware compute abstraction |
| 02 | Native AI infrastructure | Tensor runtime, CPU and GPU backends, Model Manager, inference scheduling, small specialized models |
| 03 | Semantic OS | Embeddings, semantic graph, multimodal indexing, personal context service |
| 04 | Agentic OS | Agent Runtime, intent system, native application APIs, local LLMs, Cloud Gateway |
| 05 | Adaptive intelligence | Continuous learning, predictive system optimization, multi-agent systems, more extensive multimodal processing |

## 17. Overarching concept: interaction paradigms

Three interaction paradigms with equal rank:

| Paradigm | Meaning |
|---|---|
| GUI | Human controls actions |
| CLI / API | Programs control actions |
| Intent Interface | Human delegates goals |

- All three rest on a common system and application model (Objects, Actions, Events, Capabilities, Semantics), which rests on the deterministic OS foundation.
- The user can continue to work entirely classically with mouse and keyboard, interact programmatically through APIs, or formulate goals at a higher level of abstraction.
