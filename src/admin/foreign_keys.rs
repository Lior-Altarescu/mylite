use super::*;

impl Database {
    pub(super) fn check_references(&self, stmt: &Statement) -> Result<()> {
        let target = match stmt {
            Statement::CreateTable(table) => &table.name,
            Statement::AlterTable { name, .. } => name,
            _ => return Ok(()),
        };
        let key = self.table_key(target)?;
        let (schema_name, _) = schema::parts(&key);
        // MySQL checks REFERENCES on the parent table. A column-only
        // REFERENCES grant does not authorize a foreign key.
        let check = |parent: &ObjectName| {
            let key = schema::parent(schema_name, parent)?;
            let (db, table) = schema::parts(&key);
            require(
                self.server.permits("REFERENCES", db, table),
                "1142 42000 REFERENCES command denied for table",
            )
        };
        let constraint = |item: &TableConstraint| {
            if let TableConstraint::ForeignKey { foreign_table, .. } = item {
                check(foreign_table)?;
            }
            Ok::<(), String>(())
        };
        let inline = |col: &ColumnDef| {
            if !matches!(self.version, Version::V84) {
                for opt in &col.options {
                    if let ColumnOption::ForeignKey { foreign_table, .. } = &opt.option {
                        check(foreign_table)?;
                    }
                }
            }
            Ok::<(), String>(())
        };
        if let Statement::CreateTable(table) = stmt {
            table.constraints.iter().try_for_each(constraint)?;
            table.columns.iter().try_for_each(inline)?;
        } else if let Statement::AlterTable { operations, .. } = stmt {
            for op in operations {
                match op {
                    AlterTableOperation::AddConstraint(item) => constraint(item)?,
                    AlterTableOperation::AddColumn { column_def, .. } => inline(column_def)?,
                    _ => {}
                }
            }
        }
        Ok(())
    }
}
