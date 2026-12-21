import { launch } from "./tcp.mjs";
export class MyLiteDBCluster {
  static async start(options = {}) {
    const n = options.replicas ?? 1;
    if (n < 1) throw RangeError("Expected at least one replica");
    return new MyLiteDBCluster(await launch(options, n));
  }
  constructor(nodes) {
    this.nodes = nodes;
    this.primary = nodes[0];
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
      for (const status of statuses)
        if (status?.Last_Errno) throw Error(status.Last_Error);
      if (
        statuses.every(
          (s) =>
            s?.Replica_SQL_Running === "Yes" &&
            s.Replica_IO_Running === "Yes" &&
            s.Exec_Source_Log_Pos >= source.Position &&
            s.Pending_Transactions === 0,
        )
      )
        return;
      if (Date.now() >= end) throw Error("Replication timeout");
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
  }
  stop() {
    return this.primary.stop();
  }
}
