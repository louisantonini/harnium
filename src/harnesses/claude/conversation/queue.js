function readQueue(props) {
    const p = props;
    const mq = p.messageQueue;
    if (!mq || typeof mq !== "object" || typeof mq.getCommandQueueSnapshot !== "function") {
        return null;
    }
    const snapshot = mq.getCommandQueueSnapshot();
    if (!Array.isArray(snapshot)) {
        return null;
    }
    const messages = [];
    for (const item of snapshot) {
        if (!item || typeof item !== "object" || typeof item.value !== "string" ||
            (item.wait !== undefined && typeof item.wait !== "boolean")) {
            return null;
        }
        messages.push({text: item.value, wait: item.wait === true});
    }
    return {messages};
}
