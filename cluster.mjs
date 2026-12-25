import { launch } from "./tcp.mjs";
export class MyLiteDBCluster {
  static async start(options = {}) {
    const n = options.replicas ?? (options.nodes ? options.nodes.length - 1 : 1);
    if (n < 1) throw RangeError("Expected at least one replica");
    return new MyLiteDBCluster(await launch(options, n));
  }
  constructor(nodes) {
    this.nodes = nodes;
    this.primary = nodes[nodes[0].owner.primaryIndex ?? 0];
  }
  get replicas() {
    return this.nodes.filter((n) => n !== this.primary);
  }
  async promote(index) {
    const target = this.replicas[index];
    if (!target) throw RangeError("Invalid replica");
    await target.owner.control(target.index, "promote");
    this.primary = target;
    return target;
  }
  async reseed(index) {
    const target = this.replicas[index];
    if (!target) throw RangeError("Invalid replica");
    await target.owner.control(target.index, "reseed", this.primary.index);
  }
  async waitForReplication({ timeout = 5000 } = {}) {
    if (!Number.isFinite(timeout) || timeout < 0)
      throw RangeError("Invalid timeout");
    const end = Date.now() + timeout;
    const [source] = await this.primary.query("SHOW BINARY LOG STATUS");
    for (;;) {
      const statuses = await Promise.all(
        this.replicas.map(async (r) =>
          r.online ? (await r.query("SHOW REPLICA STATUS"))[0] : undefined,
        ),
      );
      for (const status of statuses) {
        if (status?.Last_IO_Errno) throw Error(status.Last_IO_Error);
        if (status?.Last_Errno) throw Error(status.Last_Error);
      }
      // File numbers and offsets are local to each source. A chained
      // replica may already have applied a transaction from a different file.
      if (statuses.every(s => s?.Replica_SQL_Running === "Yes" &&
          s.Replica_IO_Running === "Yes" && s.Pending_Transactions === 0)) {
        let caughtUp = true;
        for (const status of statuses) {
          if (status.Executed_Gtid_Set === source.Executed_Gtid_Set) continue;
          const [row] = await this.primary.query("SELECT GTID_SUBSET(?, ?) AS ok",
            [source.Executed_Gtid_Set, status.Executed_Gtid_Set]);
          if (!row.ok) {
            caughtUp = false;
            break;
          }
        }
        if (caughtUp) return;
      }
      if (Date.now() >= end) throw Error("Replication timeout");
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
  }
  stop() {
    return this.primary.stop();
  }
}
